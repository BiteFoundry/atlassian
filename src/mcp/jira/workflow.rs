//! Jira workflow MCP handlers (parenting, custom fields, links, sprint moves, worklogs).

use futures_util::{stream, StreamExt};
use serde_json::{json, Value};

use super::super::{
    args::McpContext,
    context::{format_error, refresh_mcp_issue_cache, resolve_mcp_client},
};

pub(in crate::mcp) async fn set_jira_parent(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let key = args.required_str("key")?;
    let parent = args.required_str("parent_key")?;
    let (site, client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let parent = client
        .set_issue_parent(&key, &parent)
        .await
        .map_err(format_error)?;
    refresh_mcp_issue_cache(&client, storage, &site, &key).await;
    Ok(json!({"ok": true, "site_id": site, "key": key, "parent_key": parent}))
}

pub(in crate::mcp) async fn update_jira_custom_fields(
    ctx: &McpContext<'_>,
) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let key = args.required_str("key")?;
    let fields = args.custom_fields()?;
    let (site, client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let updated = client
        .edit_issue_custom_fields(&key, fields)
        .await
        .map_err(format_error)?;
    refresh_mcp_issue_cache(&client, storage, &site, &key).await;
    Ok(json!({"ok": true, "site_id": site, "key": key, "custom_fields": updated}))
}

pub(in crate::mcp) async fn create_jira_issue_link(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let inward = args.required_str("inward_key")?;
    let outward = args.required_str("outward_key")?;
    let link_type = args.required_str("link_type")?;
    let (site, client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let link = client
        .create_issue_link(&inward, &outward, &link_type)
        .await
        .map_err(format_error)?;
    Box::pin(async {
        tokio::join!(
            refresh_mcp_issue_cache(&client, storage, &site, &inward),
            refresh_mcp_issue_cache(&client, storage, &site, &outward),
        );
    })
    .await;
    Ok(json!({"ok": true, "site_id": site, "link": link}))
}

pub(in crate::mcp) async fn move_jira_issues_to_sprint(
    ctx: &McpContext<'_>,
) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let sprint_id = args.required_i64("sprint_id")?;
    let keys = args.required_str_array("issue_keys")?;
    let (site, client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let confirmed = client
        .move_issues_to_sprint(sprint_id, &keys)
        .await
        .map_err(format_error)?;
    Box::pin(
        stream::iter(confirmed.clone())
            .map(|key| {
                let client = &client;
                let site = &site;
                async move { refresh_mcp_issue_cache(client, storage, site, &key).await }
            })
            .buffer_unordered(4)
            .for_each(|()| async {}),
    )
    .await;
    Ok(json!({"ok": true, "site_id": site, "sprint_id": sprint_id, "issue_keys": confirmed}))
}

pub(in crate::mcp) async fn add_jira_worklog(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let key = args.required_str("key")?;
    let seconds = args.worklog_seconds()?;
    let started = args.optional_str("started")?;
    let comment = args.optional_text("comment_markdown")?;
    let (site, client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let worklog = client
        .log_issue_work(&key, seconds, started.as_deref(), comment.as_deref())
        .await
        .map_err(format_error)?;
    Ok(json!({"ok": true, "site_id": site, "key": key, "worklog": worklog}))
}
