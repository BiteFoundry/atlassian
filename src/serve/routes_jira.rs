//! Jira issue HTTP route handlers (list, CRUD, transitions, assignee, comments).

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde_json::{json, Value};

use crate::{
    atlassian::{body::BodyEdit, client::is_not_found_error, AtlassianClient},
    models::OutgoingIssue,
    resolver::resolve_rejected_assignee,
    storage::IssueListFilter,
};

use super::{
    clamp_limit, escape_jql_str, map_anyhow_error, refresh_issue_cache_after_write,
    resolve_single_site_id, resolve_site_client, resolve_write_client, run_db,
    types::{
        AssigneeBody, CommentBody, CreateIssueBody, DetailQuery, IssuesQuery, PatchIssueBody,
        SiteQuery, TransitionBody,
    },
    ApiError, AppState,
};

pub(super) async fn list_issues(
    State(state): State<Arc<AppState>>,
    Query(query): Query<IssuesQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = clamp_limit(query.limit.unwrap_or(50));
    let page_token = query
        .page_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if page_token.is_some() && query.start_at.is_some() {
        return Err(ApiError::bad_request(
            "specify either 'page_token' or 'start_at', not both",
        ));
    }
    fn nonempty(raw: Option<&str>) -> Option<&str> {
        raw.map(str::trim).filter(|s| !s.is_empty())
    }
    let project = nonempty(query.project.as_deref())
        .or_else(|| nonempty(state.config.default_project.as_deref()));
    let status = nonempty(query.status.as_deref());
    let jql = nonempty(query.jql.as_deref());

    if query.offline {
        if jql.is_some() {
            return Err(ApiError::bad_request(
                "jql cannot be evaluated offline; use project and status, or GET /search?q=<text> for a cached full-text search",
            ));
        }
        let target_site = resolve_single_site_id(&state, query.site.as_deref())?;
        let sid = target_site.clone();
        let proj = project.map(str::to_string);
        let st_filter = status.map(str::to_string);
        let (issues, total) = run_db(&state.storage, move |st| {
            let filter = IssueListFilter {
                project: proj.as_deref(),
                status_contains: st_filter.as_deref(),
                ..Default::default()
            };
            let issues = st.list_issues_filtered_for_site(&sid, &filter, limit)?;
            let total = st.count_issues_filtered_for_site(&sid, &filter)?;
            Ok((issues, total))
        })
        .await?;
        return Ok(Json(json!({
            "site_id": target_site,
            "issues": issues,
            "next_page_token": null,
            "next_start_at": null,
            "total": total,
        })));
    }

    let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
    let jql = match jql {
        Some(raw) => raw.to_string(),
        None => {
            let clauses: Vec<String> = [("project", project), ("status", status)]
                .into_iter()
                .filter_map(|(field, value)| {
                    value.map(|v| format!("{field} = \"{}\"", escape_jql_str(v)))
                })
                .collect();
            if clauses.is_empty() {
                AtlassianClient::my_open_issues_jql().to_string()
            } else {
                format!("{} ORDER BY updated DESC", clauses.join(" AND "))
            }
        }
    };

    let page = client
        .search_issues_jql(&jql, limit, page_token, query.start_at)
        .await
        .map_err(map_anyhow_error)?;
    {
        let sid = target_site.clone();
        let to_store = page.issues.clone();
        let _ = run_db(&state.storage, move |st| {
            st.upsert_issues_for_site(&sid, &to_store)
        })
        .await;
    }

    Ok(Json(json!({
        "site_id": target_site,
        "issues": page.issues,
        "next_page_token": page.next_page_token,
        "next_start_at": page.next_start_at,
        "total": page.total,
    })))
}

pub(super) async fn create_issue(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SiteQuery>,
    Json(body): Json<CreateIssueBody>,
) -> Result<Json<Value>, ApiError> {
    let project_key = body.project_key.trim();
    if project_key.is_empty() {
        return Err(ApiError::bad_request("project_key must not be empty"));
    }
    let summary = body.summary.trim();
    if summary.is_empty() {
        return Err(ApiError::bad_request("summary must not be empty"));
    }
    let issue_type = if body.issue_type.trim().is_empty() {
        "Task".to_string()
    } else {
        body.issue_type.trim().to_string()
    };

    let (target_site, client) =
        resolve_write_client(&state, query.site.as_deref().or(body.site.as_deref()))?;
    let (assignee_id, raw_assignee) = match body.assignee_id.as_deref().map(str::trim) {
        None | Some("") => (None, None),
        Some(raw) if raw.eq_ignore_ascii_case("me") => {
            let me = client.get_myself_cached().await.map_err(map_anyhow_error)?;
            (Some(me.id), None)
        }
        Some(raw) => (Some(raw.to_string()), Some(raw.to_string())),
    };
    let mut outgoing = OutgoingIssue {
        project_key: project_key.to_string(),
        issue_type,
        summary: summary.to_string(),
        description_markdown: body.description_markdown,
        priority: body.priority.filter(|s| !s.trim().is_empty()),
        assignee_id,
        labels: body.labels,
        parent_key: body.parent_key.filter(|s| !s.trim().is_empty()),
    };

    let mut resolved_assignee = None;
    let detail = match client.create_issue(&outgoing).await {
        Ok(detail) => detail,
        Err(err) => {
            if let Some(raw) = raw_assignee.as_deref() {
                match resolve_rejected_assignee(&client, project_key, raw, &err, true).await {
                    Some(Ok(user)) => {
                        outgoing.assignee_id = Some(user.id.clone());
                        resolved_assignee = Some(user);
                        client
                            .create_issue(&outgoing)
                            .await
                            .map_err(map_anyhow_error)?
                    }
                    Some(Err(ambig)) => return Err(map_anyhow_error(ambig)),
                    None => return Err(map_anyhow_error(err)),
                }
            } else {
                return Err(map_anyhow_error(err));
            }
        }
    };
    {
        let sid = target_site.clone();
        let detail_clone = detail.clone();
        let _ = run_db(&state.storage, move |st| {
            st.upsert_issue_detail_for_site(&sid, &detail_clone)
        })
        .await;
    }

    let mut payload = json!({ "ok": true, "site_id": target_site, "issue": detail });
    if let Some(user) = resolved_assignee {
        payload["resolved_assignee"] = json!({
            "id": user.id,
            "display_name": user.display_name,
        });
    }
    Ok(Json(payload))
}

pub(super) async fn get_issue(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    Query(query): Query<DetailQuery>,
) -> Result<Json<Value>, ApiError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(ApiError::bad_request("issue key must not be empty"));
    }

    let requested_fields: Vec<String> = query
        .fields
        .as_deref()
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|f| !f.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let format_issue = |detail: &crate::models::IssueDetail| -> Value {
        if !requested_fields.is_empty() {
            detail.projected_output(&requested_fields)
        } else {
            detail.output(query.compact)
        }
    };

    if query.offline {
        let target_site = resolve_single_site_id(&state, query.site.as_deref())?;
        let sid = target_site.clone();
        let key_owned = key.to_string();
        let (detail_opt, stale) = run_db(&state.storage, move |st| {
            let detail = st.get_issue_detail_for_site(&sid, &key_owned)?;
            let stale = st
                .is_issue_detail_stale_for_site(&sid, &key_owned)
                .unwrap_or(false);
            Ok((detail, stale))
        })
        .await?;
        let detail = detail_opt
            .ok_or_else(|| ApiError::not_found(format!("issue not found in cache: {key}")))?;
        return Ok(Json(json!({
            "site_id": target_site,
            "detail_stale": stale,
            "issue": format_issue(&detail),
        })));
    }

    let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
    let (mut fetched, meta) = match client.get_issue_with_meta(key).await {
        Ok(res) => res,
        Err(err) => {
            if is_not_found_error(&err) {
                let sid = target_site.clone();
                let key_owned = key.to_string();
                let _ = run_db(&state.storage, move |st| {
                    st.delete_issue_for_site(&sid, &key_owned)
                })
                .await;
            }
            return Err(map_anyhow_error(err));
        }
    };
    let sid = target_site.clone();
    let preserve_links = !meta.remote_links_ok;
    if let Ok(updated) = run_db(&state.storage, move |st| {
        let _ = st.upsert_issue_detail_for_site_merging(&sid, &mut fetched, preserve_links);
        Ok(fetched)
    })
    .await
    {
        return Ok(Json(json!({
            "site_id": target_site,
            "detail_stale": false,
            "issue": format_issue(&updated),
        })));
    }

    Err(ApiError::internal("failed to persist issue detail"))
}

pub(super) async fn patch_issue(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    Query(query): Query<SiteQuery>,
    Json(body): Json<PatchIssueBody>,
) -> Result<Json<Value>, ApiError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(ApiError::bad_request("issue key must not be empty"));
    }
    let mut patch = body.update;
    let edit = BodyEdit::from_inputs(
        patch.description_markdown.as_deref(),
        body.append_markdown.as_deref(),
        body.replace_text.as_ref(),
        None,
    )
    .map_err(|err| map_anyhow_error(err.into()))?;
    if patch.summary.is_none()
        && edit.is_none()
        && patch.priority.is_none()
        && patch.assignee_id.is_none()
        && patch.labels.is_none()
    {
        return Err(ApiError::bad_request(
            "at least one field must be provided for issue update",
        ));
    }

    let (target_site, client) =
        resolve_write_client(&state, query.site.as_deref().or(body.site.as_deref()))?;
    let raw_assignee = match patch.assignee_id.take() {
        Some(Some(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                patch.assignee_id = Some(None);
                None
            } else if trimmed.eq_ignore_ascii_case("me") {
                let me = client.get_myself_cached().await.map_err(map_anyhow_error)?;
                patch.assignee_id = Some(Some(me.id));
                None
            } else {
                patch.assignee_id = Some(Some(trimmed.to_string()));
                Some(trimmed.to_string())
            }
        }
        other => {
            patch.assignee_id = other;
            None
        }
    };
    let mut resolved_assignee = None;
    let detail = match client.edit_issue(key, &patch, edit).await {
        Ok(detail) => detail,
        Err(err) => {
            if let Some(raw) = raw_assignee.as_deref() {
                match resolve_rejected_assignee(&client, key, raw, &err, true).await {
                    Some(Ok(user)) => {
                        patch.assignee_id = Some(Some(user.id.clone()));
                        resolved_assignee = Some(user);
                        client
                            .edit_issue(key, &patch, edit)
                            .await
                            .map_err(map_anyhow_error)?
                    }
                    Some(Err(ambig)) => return Err(map_anyhow_error(ambig)),
                    None => return Err(map_anyhow_error(err)),
                }
            } else {
                return Err(map_anyhow_error(err));
            }
        }
    };
    {
        let sid = target_site.clone();
        let detail_clone = detail.clone();
        let _ = run_db(&state.storage, move |st| {
            st.upsert_issue_detail_for_site(&sid, &detail_clone)
        })
        .await;
    }

    let mut payload = json!({ "ok": true, "site_id": target_site, "issue": detail });
    if let Some(user) = resolved_assignee {
        payload["resolved_assignee"] = json!({
            "id": user.id,
            "display_name": user.display_name,
        });
    }
    Ok(Json(payload))
}

pub(super) async fn delete_issue(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    Query(query): Query<SiteQuery>,
) -> Result<Json<Value>, ApiError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(ApiError::bad_request("issue key must not be empty"));
    }
    let (target_site, client) = resolve_write_client(&state, query.site.as_deref())?;
    client.delete_issue(key).await.map_err(map_anyhow_error)?;
    {
        let sid = target_site.clone();
        let key_owned = key.to_string();
        let _ = run_db(&state.storage, move |st| {
            st.delete_issue_for_site(&sid, &key_owned)
        })
        .await;
    }
    Ok(Json(
        json!({ "ok": true, "site_id": target_site, "key": key }),
    ))
}

pub(super) async fn list_transitions(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    Query(query): Query<SiteQuery>,
) -> Result<Json<Value>, ApiError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(ApiError::bad_request("issue key must not be empty"));
    }
    let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
    let transitions = client
        .list_transitions(key)
        .await
        .map_err(map_anyhow_error)?;
    Ok(Json(
        json!({ "site_id": target_site, "key": key, "transitions": transitions }),
    ))
}

pub(super) async fn transition_issue(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    Query(query): Query<SiteQuery>,
    Json(body): Json<TransitionBody>,
) -> Result<Json<Value>, ApiError> {
    let key = key.trim();
    let transition = body.transition.trim();
    if key.is_empty() || transition.is_empty() {
        return Err(ApiError::bad_request(
            "issue key and transition must not be empty",
        ));
    }
    let (target_site, client) =
        resolve_write_client(&state, query.site.as_deref().or(body.site.as_deref()))?;
    let executed = client
        .transition_issue(key, transition, body.comment.as_deref())
        .await
        .map_err(map_anyhow_error)?;
    refresh_issue_cache_after_write(&client, &state.storage, &target_site, key).await;
    let transition_id = executed
        .as_ref()
        .map(|t| t.id.as_str())
        .unwrap_or(transition);
    let mut payload = json!({
        "ok": true,
        "site_id": target_site,
        "key": key,
        "transition": transition,
        "transition_id": transition_id,
    });
    if let Some(tr) = executed {
        payload["to_status"] = json!(tr.to_status.name);
    }
    Ok(Json(payload))
}

pub(super) async fn assign_issue(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    Query(query): Query<SiteQuery>,
    Json(body): Json<AssigneeBody>,
) -> Result<Json<Value>, ApiError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(ApiError::bad_request("issue key must not be empty"));
    }
    let (target_site, client) =
        resolve_write_client(&state, query.site.as_deref().or(body.site.as_deref()))?;
    let (mut resolved, raw_assignee) = match body.assignee_id.as_deref().map(str::trim) {
        None | Some("") => (None, None),
        Some(raw) if raw.eq_ignore_ascii_case("me") => {
            let me = client.get_myself_cached().await.map_err(map_anyhow_error)?;
            (Some(me.id), None)
        }
        Some(raw) => (Some(raw.to_string()), Some(raw.to_string())),
    };

    let mut resolved_assignee = None;
    if let Err(err) = client.assign_issue(key, resolved.as_deref()).await {
        if let Some(raw) = raw_assignee.as_deref() {
            match resolve_rejected_assignee(&client, key, raw, &err, false).await {
                Some(Ok(user)) => {
                    resolved = Some(user.id.clone());
                    resolved_assignee = Some(user);
                    client
                        .assign_issue(key, resolved.as_deref())
                        .await
                        .map_err(map_anyhow_error)?;
                }
                Some(Err(ambig)) => return Err(map_anyhow_error(ambig)),
                None => return Err(map_anyhow_error(err)),
            }
        } else {
            return Err(map_anyhow_error(err));
        }
    }
    refresh_issue_cache_after_write(&client, &state.storage, &target_site, key).await;
    let mut payload = json!({
        "ok": true,
        "site_id": target_site,
        "key": key,
        "assignee_id": resolved,
    });
    if let Some(user) = resolved_assignee {
        payload["resolved_assignee"] = json!({
            "id": user.id,
            "display_name": user.display_name,
        });
    }
    Ok(Json(payload))
}

pub(super) async fn list_issue_comments(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    Query(query): Query<SiteQuery>,
) -> Result<Json<Value>, ApiError> {
    let key = key.trim();
    let (target_site, client) = resolve_site_client(&state, query.site.as_deref())?;
    let comments = client
        .list_issue_comments(key)
        .await
        .map_err(map_anyhow_error)?;
    Ok(Json(
        json!({ "site_id": target_site, "key": key, "comments": comments }),
    ))
}

pub(super) async fn add_issue_comment(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    Query(query): Query<SiteQuery>,
    Json(body): Json<CommentBody>,
) -> Result<Json<Value>, ApiError> {
    let key = key.trim();
    if body.body_markdown.trim().is_empty() {
        return Err(ApiError::bad_request("body_markdown must not be empty"));
    }
    let (target_site, client) =
        resolve_write_client(&state, query.site.as_deref().or(body.site.as_deref()))?;
    let comment = client
        .add_issue_comment(key, &body.body_markdown)
        .await
        .map_err(map_anyhow_error)?;
    let appended = {
        let sid = target_site.clone();
        let key_owned = key.to_string();
        let comment_clone = comment.clone();
        run_db(&state.storage, move |st| {
            if st
                .get_issue_detail_for_site(&sid, &key_owned)
                .ok()
                .flatten()
                .is_some()
            {
                let _ = st.append_issue_comment_for_site(&sid, &key_owned, &comment_clone);
                Ok(true)
            } else {
                Ok(false)
            }
        })
        .await
        .unwrap_or(false)
    };
    if !appended {
        refresh_issue_cache_after_write(&client, &state.storage, &target_site, key).await;
    }
    Ok(Json(
        json!({ "ok": true, "site_id": target_site, "comment": comment }),
    ))
}
