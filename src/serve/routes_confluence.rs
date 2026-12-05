//! Confluence space, page CRUD, child listing, and comment HTTP route handlers.

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde_json::{json, Value};

use crate::{
    atlassian::{body::BodyEdit, client::is_not_found_error},
    models::{parse_offset_cursor, slice_page, ListPage, OutgoingPage},
};

use super::{
    check_listing_cursor, clamp_limit, map_anyhow_error, refresh_page_cache_after_write,
    resolve_single_site_id, resolve_site_client, resolve_write_client, run_db,
    types::{
        ChildPagesQuery, CommentBody, CreatePageBody, DetailQuery, SiteQuery, SpacePagesQuery,
        SpacesQuery, UpdatePageBody,
    },
    ApiError, AppState,
};

pub(super) async fn list_spaces(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SpacesQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = clamp_limit(query.limit.unwrap_or(50));
    let start = parse_offset_cursor(query.cursor.as_deref()).map_err(ApiError::bad_request)?;
    let target_site = resolve_single_site_id(&state, query.site.as_deref())?;
    let cached = {
        let sid = target_site.clone();
        run_db(&state.storage, move |st| st.list_spaces_for_site(&sid)).await?
    };
    let spaces = if query.refresh || cached.is_empty() {
        if !query.refresh
            && state.config.site_url.trim().is_empty()
            && state.config.sites.is_empty()
        {
            cached
        } else {
            let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
            // The whole catalog, whatever "limit" says: a partial catalog in the cache would
            // be what every later request gets back.
            let fetched = client.list_all_spaces().await.map_err(map_anyhow_error)?;
            let sid = target_site.clone();
            run_db(&state.storage, move |st| {
                let _ = st.upsert_spaces_for_site(&sid, &fetched);
                let stored = st.list_spaces_for_site(&sid)?;
                Ok(if stored.is_empty() { fetched } else { stored })
            })
            .await?
        }
    } else {
        cached
    };
    let page = slice_page(spaces, start, limit);
    Ok(Json(json!({
        "site_id": target_site,
        "has_more": page.has_more,
        "next_cursor": page.next_cursor,
        "spaces": page.items,
    })))
}

pub(super) async fn list_space_pages(
    State(state): State<Arc<AppState>>,
    Path(space): Path<String>,
    Query(query): Query<SpacePagesQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = clamp_limit(query.limit.unwrap_or(50));
    let space = space.trim();
    let target_site = resolve_single_site_id(&state, query.site.as_deref())?;
    let cursor = query
        .cursor
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty());
    let page = if query.offline {
        let start = parse_offset_cursor(cursor).map_err(ApiError::bad_request)?;
        let sid = target_site.clone();
        let space_owned = space.to_string();
        let rows = run_db(&state.storage, move |st| {
            st.list_space_root_pages_for_site(&sid, &space_owned)
        })
        .await?;
        slice_page(rows, start, limit)
    } else {
        let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
        check_listing_cursor(&client, cursor)?;
        let mut page = client
            .list_space_root_pages_page(space, limit, cursor)
            .await
            .map_err(map_anyhow_error)?;
        // Prunes only on a first page the server marked as the last one.
        let sid = target_site.clone();
        let space_owned = space.to_string();
        let first_page = cursor.is_none();
        page = run_db(&state.storage, move |st| {
            let _ = st.record_root_pages_page_for_site(&sid, &space_owned, &page, first_page);
            let _ = st.overlay_children_state_for_site(&sid, &mut page.items);
            Ok(page)
        })
        .await?;
        page
    };
    Ok(Json(json!({
        "site_id": target_site,
        "space": space,
        "has_more": page.has_more,
        "next_cursor": page.next_cursor,
        "pages": page.items,
    })))
}

pub(super) async fn get_page(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<DetailQuery>,
) -> Result<Json<Value>, ApiError> {
    let id = id.trim();
    if query.offline {
        let target_site = resolve_single_site_id(&state, query.site.as_deref())?;
        let sid = target_site.clone();
        let id_owned = id.to_string();
        let (detail_opt, stale) = run_db(&state.storage, move |st| {
            let detail = st.get_page_detail_for_site(&sid, &id_owned)?;
            let stale = st
                .is_page_detail_stale_for_site(&sid, &id_owned)
                .unwrap_or(false);
            Ok((detail, stale))
        })
        .await?;
        let detail = detail_opt
            .ok_or_else(|| ApiError::not_found(format!("page not found in cache: {id}")))?;
        return Ok(Json(json!({
            "site_id": target_site,
            "detail_stale": stale,
            "page": detail.output(query.compact),
        })));
    }

    let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
    let (mut fetched, meta) = match client
        .get_page_with_meta_in_cache(id, &target_site, &state.storage)
        .await
    {
        Ok(res) => res,
        Err(err) => {
            if is_not_found_error(&err) {
                let sid = target_site.clone();
                let id_owned = id.to_string();
                let _ = run_db(&state.storage, move |st| {
                    st.delete_page_for_site(&sid, &id_owned)
                })
                .await;
            }
            return Err(map_anyhow_error(err));
        }
    };
    let sid = target_site.clone();
    let fetched = run_db(&state.storage, move |st| {
        let _ = st.upsert_page_detail_for_site_with_meta(&sid, &mut fetched, meta);
        Ok(fetched)
    })
    .await?;
    Ok(Json(
        json!({ "site_id": target_site, "detail_stale": false, "page": fetched.output(query.compact) }),
    ))
}

pub(super) async fn list_child_pages(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ChildPagesQuery>,
) -> Result<Json<Value>, ApiError> {
    let id = id.trim();
    let target_site = resolve_single_site_id(&state, query.site.as_deref())?;
    let cursor = query
        .cursor
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty());
    let page = if query.offline {
        let sid = target_site.clone();
        let id_owned = id.to_string();
        let cached = run_db(&state.storage, move |st| {
            st.list_child_pages_for_site(&sid, &id_owned)
        })
        .await?;
        match (query.limit, cursor) {
            // Without "limit" and "cursor" the cached children come back whole, as before.
            (None, None) => ListPage {
                items: cached,
                has_more: Some(false),
                next_cursor: None,
            },
            (limit, cursor) => slice_page(
                cached,
                parse_offset_cursor(cursor).map_err(ApiError::bad_request)?,
                clamp_limit(limit.unwrap_or(100)),
            ),
        }
    } else {
        let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
        check_listing_cursor(&client, cursor)?;
        let limit = clamp_limit(query.limit.unwrap_or(100));
        let mut page = client
            .list_child_pages_page(id, limit, cursor)
            .await
            .map_err(map_anyhow_error)?;
        // Prunes only on a first page the server marked as the last one.
        let sid = target_site.clone();
        let id_owned = id.to_string();
        let first_page = cursor.is_none();
        page = run_db(&state.storage, move |st| {
            let _ = st.record_child_pages_page_for_site(&sid, &id_owned, &page, first_page);
            let _ = st.overlay_children_state_for_site(&sid, &mut page.items);
            Ok(page)
        })
        .await?;
        page
    };
    Ok(Json(json!({
        "site_id": target_site,
        "parent_id": id,
        "has_more": page.has_more,
        "next_cursor": page.next_cursor,
        "pages": page.items,
    })))
}

pub(super) async fn create_page(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SiteQuery>,
    Json(body): Json<CreatePageBody>,
) -> Result<Json<Value>, ApiError> {
    let space = body.space_id_or_key.trim();
    let title = body.title.trim();
    if space.is_empty() {
        return Err(ApiError::bad_request("space_id_or_key must not be empty"));
    }
    if title.is_empty() {
        return Err(ApiError::bad_request("title must not be empty"));
    }
    let (target_site, client) =
        resolve_write_client(&state, query.site.as_deref().or(body.site.as_deref()))?;
    let req = OutgoingPage {
        space_id_or_key: space.to_string(),
        parent_id: body.parent_id.filter(|s| !s.trim().is_empty()),
        title: title.to_string(),
        body_markdown: body.body_markdown,
    };
    let detail = client.create_page(&req).await.map_err(map_anyhow_error)?;
    {
        let sid = target_site.clone();
        let detail_clone = detail.clone();
        let _ = run_db(&state.storage, move |st| {
            st.upsert_page_detail_for_site(&sid, &detail_clone)
        })
        .await;
    }
    Ok(Json(
        json!({ "ok": true, "site_id": target_site, "page": detail }),
    ))
}

pub(super) async fn update_page(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<SiteQuery>,
    Json(body): Json<UpdatePageBody>,
) -> Result<Json<Value>, ApiError> {
    let id = id.trim();
    let edit = BodyEdit::from_inputs(
        body.body_markdown.as_deref(),
        body.append_markdown.as_deref(),
        body.replace_text.as_ref(),
        body.replace_section.as_ref(),
    )
    .map_err(|err| map_anyhow_error(err.into()))?;
    let (target_site, client) =
        resolve_write_client(&state, query.site.as_deref().or(body.site.as_deref()))?;

    if body.dry_run {
        let preview = client
            .preview_page_edit(
                id,
                body.title,
                edit,
                Some(body.prev_version),
                body.version_message,
            )
            .await
            .map_err(map_anyhow_error)?;
        return Ok(Json(
            json!({ "ok": true, "site_id": target_site, "dry_run": true, "preview": preview }),
        ));
    }
    let detail = client
        .edit_page(
            id,
            body.title,
            edit,
            Some(body.prev_version),
            body.version_message,
        )
        .await
        .map_err(map_anyhow_error)?;
    {
        let sid = target_site.clone();
        let detail_clone = detail.clone();
        let _ = run_db(&state.storage, move |st| {
            st.upsert_page_detail_for_site(&sid, &detail_clone)
        })
        .await;
    }
    Ok(Json(
        json!({ "ok": true, "site_id": target_site, "page": detail }),
    ))
}

pub(super) async fn delete_page(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<SiteQuery>,
) -> Result<Json<Value>, ApiError> {
    let id = id.trim();
    if id.is_empty() {
        return Err(ApiError::bad_request("page id must not be empty"));
    }
    let (target_site, client) = resolve_write_client(&state, query.site.as_deref())?;
    client.delete_page(id).await.map_err(map_anyhow_error)?;
    {
        let sid = target_site.clone();
        let id_owned = id.to_string();
        let _ = run_db(&state.storage, move |st| {
            st.delete_page_for_site(&sid, &id_owned)
        })
        .await;
    }
    Ok(Json(
        json!({ "ok": true, "site_id": target_site, "id": id }),
    ))
}

pub(super) async fn list_page_comments(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<SiteQuery>,
) -> Result<Json<Value>, ApiError> {
    let id = id.trim();
    let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
    let comments = client
        .list_page_comments(id)
        .await
        .map_err(map_anyhow_error)?;
    Ok(Json(
        json!({ "site_id": target_site, "page_id": id, "comments": comments }),
    ))
}

pub(super) async fn add_page_comment(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<SiteQuery>,
    Json(body): Json<CommentBody>,
) -> Result<Json<Value>, ApiError> {
    let id = id.trim();
    if body.body_markdown.trim().is_empty() {
        return Err(ApiError::bad_request("body_markdown must not be empty"));
    }
    let (target_site, client) =
        resolve_write_client(&state, query.site.as_deref().or(body.site.as_deref()))?;
    let comment = client
        .add_page_comment(id, &body.body_markdown)
        .await
        .map_err(map_anyhow_error)?;
    let appended = {
        let sid = target_site.clone();
        let id_owned = id.to_string();
        let comment_clone = comment.clone();
        run_db(&state.storage, move |st| {
            if st
                .get_page_detail_for_site(&sid, &id_owned)
                .ok()
                .flatten()
                .is_some()
            {
                let _ = st.append_page_comment_for_site(&sid, &id_owned, &comment_clone);
                Ok(true)
            } else {
                Ok(false)
            }
        })
        .await
        .unwrap_or(false)
    };
    if !appended {
        refresh_page_cache_after_write(&client, &state.storage, &target_site, id).await;
    }
    Ok(Json(
        json!({ "ok": true, "site_id": target_site, "comment": comment }),
    ))
}
