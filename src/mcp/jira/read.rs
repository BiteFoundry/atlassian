//! Read-only Jira and Jira Agile MCP tool handlers.

use serde_json::{json, Value};

use crate::{
    atlassian::{client::is_not_found_error, AtlassianClient},
    models::{parse_offset_cursor, slice_page, FederatedSearchHit},
    serve::{clamp_limit, escape_jql_str, looks_like_jql_expr},
};

use super::super::{
    args::McpContext,
    context::{format_error, resolve_mcp_client, resolve_mcp_single_site_id, OFFLINE_JQL_ERROR},
};

pub(in crate::mcp) async fn list_projects(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let offset = parse_offset_cursor(args.optional_str("cursor")?.as_deref())?;
    let refresh = args.optional_bool("refresh")?.unwrap_or(false);
    let limit = clamp_limit(args.optional_usize("limit")?.unwrap_or(50));
    let target_site = resolve_mcp_single_site_id(config, client, site_arg.as_deref())?;
    let cached = storage
        .list_projects_for_site(&target_site)
        .map_err(format_error)?;
    let all = if refresh || cached.is_empty() {
        if !refresh && config.site_url.trim().is_empty() && config.sites.is_empty() {
            cached
        } else {
            let (target_site, target_client) =
                resolve_mcp_client(config, client, site_arg.as_deref())?;
            let fetched = target_client.list_projects().await.map_err(format_error)?;
            let _ = storage.upsert_projects_for_site(&target_site, &fetched);
            let stored = storage
                .list_projects_for_site(&target_site)
                .map_err(format_error)?;
            if stored.is_empty() {
                fetched
            } else {
                stored
            }
        }
    } else {
        cached
    };
    let page = slice_page(all, offset, limit);
    Ok(json!({
        "site_id": target_site,
        "projects": page.items,
        "returned": page.items.len(),
        "has_more": page.has_more,
        "next_cursor": page.next_cursor,
    }))
}

pub(in crate::mcp) async fn list_boards(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let offset = parse_offset_cursor(args.optional_str("cursor")?.as_deref())?;
    let project = args.optional_str("project")?;
    let refresh = args.optional_bool("refresh")?.unwrap_or(false);
    let limit = clamp_limit(args.optional_usize("limit")?.unwrap_or(50));
    let target_site = resolve_mcp_single_site_id(config, client, site_arg.as_deref())?;
    let cached = storage
        .list_boards_for_site(&target_site, project.as_deref())
        .map_err(format_error)?;
    let all = if refresh || cached.is_empty() {
        if !refresh && config.site_url.trim().is_empty() && config.sites.is_empty() {
            cached
        } else {
            let (target_site, target_client) =
                resolve_mcp_client(config, client, site_arg.as_deref())?;
            let fetched = target_client
                .list_boards(project.as_deref())
                .await
                .map_err(format_error)?;
            let _ = storage.upsert_boards_for_site(&target_site, &fetched);
            let stored = storage
                .list_boards_for_site(&target_site, project.as_deref())
                .map_err(format_error)?;
            if stored.is_empty() {
                fetched
            } else {
                stored
            }
        }
    } else {
        cached
    };
    let page = slice_page(all, offset, limit);
    Ok(json!({
        "site_id": target_site,
        "boards": page.items,
        "returned": page.items.len(),
        "has_more": page.has_more,
        "next_cursor": page.next_cursor,
    }))
}

pub(in crate::mcp) async fn list_sprints(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let board_id = args.required_i64("board_id")?;
    let limit = clamp_limit(args.optional_usize("limit")?.unwrap_or(50));
    let offset = parse_offset_cursor(args.optional_str("cursor")?.as_deref())?;
    let offline = args.optional_bool("offline")?.unwrap_or(false);
    let target_site = resolve_mcp_single_site_id(config, client, site_arg.as_deref())?;
    let page = if offline {
        let rows = storage
            .list_sprints_for_site(&target_site, board_id)
            .map_err(format_error)?;
        slice_page(rows, offset, limit)
    } else {
        let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
        let fetched = target_client
            .list_board_sprints_page(board_id, limit, offset)
            .await
            .map_err(format_error)?;
        let _ = storage.upsert_sprints_for_site(&target_site, &fetched.items);
        fetched
    };
    Ok(json!({
        "site_id": target_site,
        "board_id": board_id,
        "sprints": page.items,
        "returned": page.items.len(),
        "has_more": page.has_more,
        "next_cursor": page.next_cursor,
    }))
}

pub(in crate::mcp) async fn get_board_issues(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let board_id = args.required_i64("board_id")?;
    let sprint_id = args.optional_i64("sprint_id")?;
    let limit = clamp_limit(args.optional_usize("limit")?.unwrap_or(50));
    let cursor = args.optional_str("cursor")?;
    let offset = parse_offset_cursor(cursor.as_deref())?;
    let offline = args.optional_bool("offline")?.unwrap_or(false);
    let target_site = resolve_mcp_single_site_id(config, client, site_arg.as_deref())?;

    let page = if offline {
        let rows = storage
            .list_board_issues_for_site(
                &target_site,
                board_id,
                sprint_id,
                offset.saturating_add(limit).saturating_add(1),
            )
            .map_err(format_error)?;
        slice_page(rows, offset, limit)
    } else {
        let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
        let fetched = target_client
            .list_board_issues_page(board_id, sprint_id, limit, offset)
            .await
            .map_err(format_error)?;
        let _ = storage.record_board_issues_page_for_site(
            &target_site,
            board_id,
            sprint_id,
            &fetched,
            cursor.is_none(),
        );
        fetched
    };
    Ok(json!({
        "site_id": target_site,
        "board_id": board_id,
        "sprint_id": sprint_id,
        "issues": page.items,
        "returned": page.items.len(),
        "has_more": page.has_more,
        "next_cursor": page.next_cursor,
    }))
}

pub(in crate::mcp) async fn search_jira_issues(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let scoped_site = &ctx.scoped_site;
    let jql = args.optional_str("jql")?;
    let query = args.optional_str("query")?;
    let project = args.optional_str("project")?;
    let limit = clamp_limit(args.optional_usize("limit")?.unwrap_or(50));
    let page_token = args.optional_str("page_token")?;
    let start_at = args.optional_nonneg_usize("start_at")?;
    if page_token.is_some() && start_at.is_some() {
        return Err("specify either 'page_token' or 'start_at', not both".to_string());
    }
    let offline = args.optional_bool("offline")?.unwrap_or(false);

    if offline {
        if let Some(q) = query.as_deref() {
            // Only the text reaches the full-text index; project narrows its hits, so
            // ask for the most hits a call allows and cut to limit after filtering.
            let key_prefix = project
                .as_deref()
                .map(|p| format!("{}-", p.to_ascii_lowercase()));
            let fetch = if key_prefix.is_some() {
                clamp_limit(usize::MAX)
            } else {
                limit
            };
            let hits: Vec<FederatedSearchHit> = storage
                .search_issues_scoped(q, scoped_site.as_deref(), fetch)
                .map_err(format_error)?
                .into_iter()
                .filter(|(_, hit)| {
                    key_prefix
                        .as_deref()
                        .is_none_or(|prefix| hit.id_or_key.to_ascii_lowercase().starts_with(prefix))
                })
                .take(limit)
                .map(|(sid, hit)| {
                    let sname = config
                        .find_effective_site(&sid)
                        .map(|s| s.display_name().to_string());
                    FederatedSearchHit::new(sid, sname, hit)
                })
                .collect();
            return Ok(json!({
                "offline": true,
                "site_id": scoped_site,
                "query": q,
                "hits": hits,
            }));
        }
        if jql.is_some() {
            return Err(OFFLINE_JQL_ERROR.to_string());
        }
        let target_site = resolve_mcp_single_site_id(config, client, site_arg.as_deref())?;
        let issues = storage
            .list_issues_for_site(&target_site, project.as_deref(), limit)
            .map_err(format_error)?;
        return Ok(json!({
            "offline": true,
            "site_id": target_site,
            "issues": issues,
        }));
    }

    let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let effective_jql = if let Some(raw_jql) = jql {
        raw_jql
    } else if let Some(q) = query {
        if looks_like_jql_expr(&q) {
            q
        } else if let Some(proj) = project.as_deref() {
            format!(
                "project = \"{}\" AND text ~ \"{}\" ORDER BY updated DESC",
                escape_jql_str(proj),
                escape_jql_str(&q)
            )
        } else {
            format!("text ~ \"{}\" ORDER BY updated DESC", escape_jql_str(&q))
        }
    } else if let Some(proj) = project.as_deref().or(config.default_project.as_deref()) {
        format!(
            "project = \"{}\" ORDER BY updated DESC",
            escape_jql_str(proj.trim())
        )
    } else {
        AtlassianClient::my_open_issues_jql().to_string()
    };

    let page = target_client
        .search_issues_jql(&effective_jql, limit, page_token.as_deref(), start_at)
        .await
        .map_err(format_error)?;
    let _ = storage.upsert_issues_for_site(&target_site, &page.issues);

    Ok(json!({
        "site_id": target_site,
        "jql": effective_jql,
        "issues": page.issues,
        "next_page_token": page.next_page_token,
        "next_start_at": page.next_start_at,
        "total": page.total,
    }))
}

pub(in crate::mcp) async fn get_jira_issue(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let key = args.required_str("key")?;
    let offline = args.optional_bool("offline")?.unwrap_or(false);
    let compact = args.optional_bool("compact")?.unwrap_or(true);
    let fields = args.optional_str_array("fields")?;
    let hint = "get_jira_issue with fields:[...] or compact:false";
    let format_issue = |detail: &crate::models::IssueDetail| -> Value {
        if !fields.is_empty() {
            detail.projected_output(&fields)
        } else if compact {
            detail.compact_output(hint)
        } else {
            detail.output(false)
        }
    };
    if offline {
        let target_site = resolve_mcp_single_site_id(config, client, site_arg.as_deref())?;
        let detail = storage
            .get_issue_detail_for_site(&target_site, &key)
            .map_err(format_error)?
            .ok_or_else(|| format!("issue not found in cache: {key}"))?;
        let stale = storage
            .is_issue_detail_stale_for_site(&target_site, &key)
            .unwrap_or(false);
        return Ok(json!({
            "site_id": target_site,
            "detail_stale": stale,
            "issue": format_issue(&detail),
        }));
    }
    let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let (mut fetched, meta) = match target_client.get_issue_with_meta(&key).await {
        Ok(res) => res,
        Err(err) => {
            if is_not_found_error(&err) {
                let _ = storage.delete_issue_for_site(&target_site, &key);
            }
            return Err(format_error(err));
        }
    };
    let _ = storage.upsert_issue_detail_for_site_merging(
        &target_site,
        &mut fetched,
        !meta.remote_links_ok,
    );
    Ok(json!({
        "site_id": target_site,
        "detail_stale": false,
        "issue": format_issue(&fetched),
    }))
}
