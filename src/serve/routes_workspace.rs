//! Workspace, Agile catalog, federated search, and sync HTTP route handlers.

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde_json::{json, Value};

use crate::{
    models::{parse_offset_cursor, slice_page, FederatedSearchHit},
    sync,
};

use super::{
    clamp_limit, escape_jql_str, issue_to_hit, looks_like_cql_expr, looks_like_jql_expr,
    map_anyhow_error, page_to_hit, resolve_single_site_id, resolve_site_client, resolve_site_id,
    run_db, site_name_lookup,
    types::{BoardIssuesQuery, BoardsQuery, RefreshQuery, SearchQuery, SiteQuery, SprintsQuery},
    ApiError, AppState,
};

pub(super) async fn list_sites(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    let effective_sites = state.config.effective_sites();
    let sites_out = run_db(&state.storage, move |st| {
        let mut sites_out = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();

        for site in effective_sites {
            seen_ids.insert(site.id.to_ascii_lowercase());
            let (issue_count, page_count) = st
                .issue_and_page_counts_for_site(&site.id)
                .unwrap_or_default();
            let db_rec = st.get_site(&site.id).ok().flatten();
            sites_out.push(json!({
                "id": site.id,
                "name": site.display_name(),
                "site_url": site.site_url,
                "confluence_url": site.effective_confluence_root(),
                "deployment": site.deployment.as_str(),
                "cloud_id": site.cloud_id,
                "account_id": site.account_id,
                "enabled": site.enabled,
                "issue_count": issue_count,
                "page_count": page_count,
                "last_synced_at": db_rec.as_ref().and_then(|r| r.last_synced_at.clone()),
                "last_error": db_rec.as_ref().and_then(|r| r.last_error.clone()),
            }));
        }

        if let Ok(db_sites) = st.list_sites() {
            for rec in db_sites {
                if seen_ids.insert(rec.site_id.to_ascii_lowercase()) {
                    let (issue_count, page_count) = st
                        .issue_and_page_counts_for_site(&rec.site_id)
                        .unwrap_or_default();
                    sites_out.push(json!({
                        "id": rec.site_id,
                        "name": rec.name,
                        "site_url": rec.site_url,
                        "confluence_url": "",
                        "deployment": rec.deployment,
                        "cloud_id": null,
                        "account_id": "default",
                        "enabled": rec.enabled,
                        "issue_count": issue_count,
                        "page_count": page_count,
                        "last_synced_at": rec.last_synced_at,
                        "last_error": rec.last_error,
                    }));
                }
            }
        }
        Ok(sites_out)
    })
    .await?;

    Ok(Json(json!({
        "active_site": state.config.active_site,
        "default_site": state.config.default_site,
        "sites": sites_out,
    })))
}

pub(super) async fn get_myself(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SiteQuery>,
) -> Result<Json<Value>, ApiError> {
    let (site_id, client) = resolve_site_client(&state, query.site.as_deref())?;
    let me = client.get_myself().await.map_err(map_anyhow_error)?;
    client.set_cached_me(me.clone());
    Ok(Json(json!({ "site_id": site_id, "user": me })))
}

pub(super) async fn list_projects(
    State(state): State<Arc<AppState>>,
    Query(query): Query<RefreshQuery>,
) -> Result<Json<Value>, ApiError> {
    let target_site = resolve_single_site_id(&state, query.site.as_deref())?;
    let cached = {
        let sid = target_site.clone();
        run_db(&state.storage, move |st| st.list_projects_for_site(&sid)).await?
    };
    let projects = if query.refresh || cached.is_empty() {
        let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
        match client.list_projects().await {
            Ok(fetched) => {
                let sid = target_site.clone();
                run_db(&state.storage, move |st| {
                    let _ = st.upsert_projects_for_site(&sid, &fetched);
                    let stored = st.list_projects_for_site(&sid)?;
                    Ok(if stored.is_empty() { fetched } else { stored })
                })
                .await?
            }
            Err(err) if !query.refresh && !cached.is_empty() => {
                let _ = err;
                cached
            }
            Err(err) if !query.refresh => {
                if state.config.site_url.trim().is_empty() && state.config.sites.is_empty() {
                    cached
                } else {
                    return Err(map_anyhow_error(err));
                }
            }
            Err(err) => return Err(map_anyhow_error(err)),
        }
    } else {
        cached
    };

    Ok(Json(
        json!({ "site_id": target_site, "projects": projects }),
    ))
}

pub(super) async fn list_boards(
    State(state): State<Arc<AppState>>,
    Query(query): Query<BoardsQuery>,
) -> Result<Json<Value>, ApiError> {
    let project = query
        .project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let target_site = resolve_single_site_id(&state, query.site.as_deref())?;
    let cached = {
        let sid = target_site.clone();
        let proj = project.map(str::to_string);
        run_db(&state.storage, move |st| {
            st.list_boards_for_site(&sid, proj.as_deref())
        })
        .await?
    };
    let boards = if query.refresh || cached.is_empty() {
        if !query.refresh
            && state.config.site_url.trim().is_empty()
            && state.config.sites.is_empty()
        {
            cached
        } else {
            let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
            let fetched = client
                .list_boards(project)
                .await
                .map_err(map_anyhow_error)?;
            let sid = target_site.clone();
            let proj = project.map(str::to_string);
            run_db(&state.storage, move |st| {
                let _ = st.upsert_boards_for_site(&sid, &fetched);
                let stored = st.list_boards_for_site(&sid, proj.as_deref())?;
                Ok(if stored.is_empty() { fetched } else { stored })
            })
            .await?
        }
    } else {
        cached
    };

    Ok(Json(json!({ "site_id": target_site, "boards": boards })))
}

pub(super) async fn list_board_sprints(
    State(state): State<Arc<AppState>>,
    Path(board_id): Path<i64>,
    Query(query): Query<SprintsQuery>,
) -> Result<Json<Value>, ApiError> {
    let target_site = resolve_single_site_id(&state, query.site.as_deref())?;
    let sprints = if query.offline {
        let sid = target_site.clone();
        run_db(&state.storage, move |st| {
            st.list_sprints_for_site(&sid, board_id)
        })
        .await?
    } else {
        let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
        let fetched = client
            .list_board_sprints(board_id)
            .await
            .map_err(map_anyhow_error)?;
        let sid = target_site.clone();
        let to_store = fetched.clone();
        let _ = run_db(&state.storage, move |st| {
            st.upsert_sprints_for_site(&sid, &to_store)
        })
        .await;
        fetched
    };

    Ok(Json(
        json!({ "site_id": target_site, "board_id": board_id, "sprints": sprints }),
    ))
}

pub(super) async fn list_board_issues(
    State(state): State<Arc<AppState>>,
    Path(board_id): Path<i64>,
    Query(query): Query<BoardIssuesQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = clamp_limit(query.limit.unwrap_or(50));
    let start = parse_offset_cursor(query.cursor.as_deref()).map_err(ApiError::bad_request)?;
    let target_site = resolve_single_site_id(&state, query.site.as_deref())?;
    let page = if query.offline {
        // One row past the page tells whether the cache holds more.
        let sid = target_site.clone();
        let sprint_id = query.sprint_id;
        let fetch_limit = start.saturating_add(limit).saturating_add(1);
        let rows = run_db(&state.storage, move |st| {
            st.list_board_issues_for_site(&sid, board_id, sprint_id, fetch_limit)
        })
        .await?;
        slice_page(rows, start, limit)
    } else {
        let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
        let page = client
            .list_board_issues_page(board_id, query.sprint_id, limit, start)
            .await
            .map_err(map_anyhow_error)?;
        // Prunes only on a first page the server marked as the last one.
        let sid = target_site.clone();
        let sprint_id = query.sprint_id;
        let page_to_store = page.clone();
        let first_page = start == 0;
        let _ = run_db(&state.storage, move |st| {
            st.record_board_issues_page_for_site(
                &sid,
                board_id,
                sprint_id,
                &page_to_store,
                first_page,
            )
        })
        .await;
        page
    };

    Ok(Json(json!({
        "site_id": target_site,
        "board_id": board_id,
        "sprint_id": query.sprint_id,
        "has_more": page.has_more,
        "next_cursor": page.next_cursor,
        "issues": page.items,
    })))
}

pub(super) async fn search(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Value>, ApiError> {
    let q = query.q.trim();
    if q.is_empty() {
        return Err(ApiError::bad_request("query 'q' must not be empty"));
    }
    let scope = query
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all")
        .to_ascii_lowercase();
    if !matches!(scope.as_str(), "all" | "jira" | "confluence") {
        return Err(ApiError::bad_request(format!(
            "invalid scope '{scope}' (expected all, jira, or confluence)"
        )));
    }
    let limit = clamp_limit(query.limit.unwrap_or(30));
    let scoped_site = resolve_site_id(&state, query.site.as_deref())?;

    let hits: Vec<FederatedSearchHit> = if !query.remote {
        let q_owned = q.to_string();
        let scope_owned = scope.clone();
        let scoped_site_clone = scoped_site.clone();
        let scoped_hits = run_db(&state.storage, move |st| match scope_owned.as_str() {
            "jira" => st.search_issues_scoped(&q_owned, scoped_site_clone.as_deref(), limit),
            "confluence" => st.search_pages_scoped(&q_owned, scoped_site_clone.as_deref(), limit),
            _ => st.unified_search_scoped(&q_owned, scoped_site_clone.as_deref(), limit),
        })
        .await?;
        scoped_hits
            .into_iter()
            .map(|(sid, hit)| {
                let sname = site_name_lookup(&state.config, &sid);
                FederatedSearchHit::new(sid, sname, hit)
            })
            .collect()
    } else {
        let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
        let target_name = site_name_lookup(&state.config, &target_site);
        let mut combined = Vec::new();
        let want_jira = scope == "all" || scope == "jira";
        let want_conf = scope == "all" || scope == "confluence";
        let jira_fut = async {
            if !want_jira {
                return Ok(None);
            }
            let jql = if looks_like_jql_expr(q) {
                q.to_string()
            } else {
                format!("text ~ \"{}\"", escape_jql_str(q))
            };
            client
                .search_issues_jql(&jql, limit, None, None)
                .await
                .map(Some)
        };
        let conf_fut = async {
            if !want_conf {
                return Ok(None);
            }
            let cql = if looks_like_cql_expr(q) {
                q.to_string()
            } else {
                format!("text ~ \"{}\"", escape_jql_str(q))
            };
            client.search_confluence_cql(&cql, limit).await.map(Some)
        };
        let (jira_res, conf_res) = tokio::join!(jira_fut, conf_fut);
        if let Some(page) = jira_res.map_err(map_anyhow_error)? {
            let sid = target_site.clone();
            let to_store = page.issues.clone();
            let _ = run_db(&state.storage, move |st| {
                st.upsert_issues_for_site(&sid, &to_store)
            })
            .await;
            combined.extend(page.issues.iter().map(|i| {
                FederatedSearchHit::new(target_site.clone(), target_name.clone(), issue_to_hit(i))
            }));
        }
        if let Some(pages) = conf_res.map_err(map_anyhow_error)? {
            let sid = target_site.clone();
            let to_store = pages.clone();
            let _ = run_db(&state.storage, move |st| {
                st.upsert_pages_for_site(&sid, &to_store)
            })
            .await;
            combined.extend(pages.iter().map(|p| {
                FederatedSearchHit::new(target_site.clone(), target_name.clone(), page_to_hit(p))
            }));
        }
        crate::storage::sort_federated_hits(&mut combined);
        combined.truncate(limit);
        combined
    };

    Ok(Json(json!({
        "query": q,
        "scope": scope,
        "site_id": scoped_site,
        "remote": query.remote,
        "hits": hits,
    })))
}

pub(super) async fn sync_workspace(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SiteQuery>,
) -> Result<Json<Value>, ApiError> {
    // No site (and no --site) or "site=all": every enabled site; a named site: that one.
    let scope = resolve_site_id(&state, query.site.as_deref())?;
    if scope.is_none() && state.site_pool.enabled_clients().len() > 1 {
        let targets = sync::sync_targets(&state.site_pool);
        let mut breakers = sync::CircuitBreakerMap::new();
        let outcome = sync::run_multi_site_sync(
            &targets,
            &state.storage,
            &mut breakers,
            sync::DEFAULT_MULTI_SITE_CONCURRENCY,
            None,
        )
        .await;
        let counts = run_db(&state.storage, |st| st.cache_counts()).await?;
        return Ok(Json(json!({
            "ok": outcome.succeeded_sites > 0,
            "summary": outcome.summary,
            "sites": outcome.per_site,
            "counts": counts,
        })));
    }
    let (site_id, client) = resolve_site_client(&state, scope.as_deref())?;
    let (summary, warnings) = sync::sync_site(&site_id, &client, &state.storage)
        .await
        .map_err(map_anyhow_error)?;
    let counts = run_db(&state.storage, |st| st.cache_counts()).await?;
    let mut payload = json!({
        "ok": true,
        "site_id": site_id,
        "summary": summary,
        "counts": counts,
    });
    if !warnings.is_empty() {
        payload["warnings"] = json!(warnings);
    }
    Ok(Json(payload))
}
