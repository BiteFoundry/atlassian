//! Core Jira issue write, transition, assignment, comment, and attachment MCP handlers.

use std::path::Path;

use serde_json::{json, Value};

use crate::{
    atlassian::body::BodyEdit,
    models::{IssueUpdate, OutgoingIssue},
    resolver::resolve_rejected_assignee,
};

use super::super::{
    args::McpContext,
    context::{format_error, refresh_mcp_issue_cache, resolve_mcp_client, ASSIGNEE_REQUIRED},
};

pub(in crate::mcp) async fn create_jira_issue(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let project_key = args.required_str("project_key")?;
    let summary = args.required_str("summary")?;
    let issue_type = args
        .optional_str("issue_type")?
        .unwrap_or_else(|| "Task".to_string());
    let description_markdown = args
        .optional_text("description_markdown")?
        .unwrap_or_default();
    let priority = args.optional_str("priority")?;
    let raw_assignee = args.optional_str("assignee_id")?;
    let labels = args.optional_str_array("labels")?;
    let parent_key = args.optional_str("parent_key")?;
    let compact = args.optional_bool("compact")?.unwrap_or(true);

    let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let (assignee_id, raw_for_fallback) = match raw_assignee.as_deref() {
        Some(v) if v.eq_ignore_ascii_case("me") => {
            let me = target_client
                .get_myself_cached()
                .await
                .map_err(format_error)?;
            (Some(me.id), None)
        }
        Some(v) => (Some(v.to_string()), Some(v.to_string())),
        None => (None, None),
    };
    let mut req = OutgoingIssue {
        project_key,
        issue_type,
        summary,
        description_markdown,
        priority,
        assignee_id,
        labels,
        parent_key,
    };
    let mut resolved_assignee = None;
    let detail = match Box::pin(target_client.create_issue(&req)).await {
        Ok(detail) => detail,
        Err(err) => {
            if let Some(raw) = raw_for_fallback.as_deref() {
                match Box::pin(resolve_rejected_assignee(
                    &target_client,
                    &req.project_key,
                    raw,
                    &err,
                    true,
                ))
                .await
                {
                    Some(Ok(user)) => {
                        req.assignee_id = Some(user.id.clone());
                        resolved_assignee = Some(user);
                        Box::pin(target_client.create_issue(&req))
                            .await
                            .map_err(format_error)?
                    }
                    Some(Err(ambig)) => return Err(format_error(ambig)),
                    None => return Err(format_error(err)),
                }
            } else {
                return Err(format_error(err));
            }
        }
    };
    let _ = storage.upsert_issue_detail_for_site(&target_site, &detail);
    let mut payload = json!({
        "ok": true,
        "site_id": target_site,
        "issue": if compact { detail.write_output() } else { detail.output(false) },
    });
    if let Some(user) = resolved_assignee {
        payload["resolved_assignee"] = json!({
            "id": user.id,
            "display_name": user.display_name,
        });
    }
    Ok(payload)
}

pub(in crate::mcp) async fn update_jira_issue(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let key = args.required_str("key")?;
    let summary = args.optional_str("summary")?;
    let (full, append, replacement) = args.body_inputs("description_markdown")?;
    let edit = BodyEdit::from_inputs(
        full.as_deref(),
        append.as_deref(),
        replacement.as_ref(),
        None,
    )
    .map_err(|e| format_error(e.into()))?;
    let priority = args.optional_str("priority")?;
    let raw_assignee = args.optional_nullable_str("assignee_id")?;
    let labels = args.optional_str_array_opt("labels")?;
    let compact = args.optional_bool("compact")?.unwrap_or(true);

    let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let (assignee_id, raw_for_fallback) = match raw_assignee {
        Some(Some(v)) if v.eq_ignore_ascii_case("me") => {
            let me = target_client
                .get_myself_cached()
                .await
                .map_err(format_error)?;
            (Some(Some(me.id)), None)
        }
        Some(Some(v)) => (Some(Some(v.clone())), Some(v)),
        other => (other, None),
    };
    let mut patch = IssueUpdate {
        summary,
        description_markdown: None,
        priority,
        assignee_id,
        labels,
    };
    if args.optional_bool("dry_run")?.unwrap_or(false) {
        let preview = target_client
            .preview_issue_edit(&key, &patch, edit)
            .await
            .map_err(format_error)?;
        return Ok(
            json!({ "ok": true, "site_id": target_site, "dry_run": true, "preview": preview }),
        );
    }
    let mut resolved_assignee = None;
    let detail = match Box::pin(target_client.edit_issue(&key, &patch, edit)).await {
        Ok(detail) => detail,
        Err(err) => {
            if let Some(raw) = raw_for_fallback.as_deref() {
                match Box::pin(resolve_rejected_assignee(
                    &target_client,
                    &key,
                    raw,
                    &err,
                    true,
                ))
                .await
                {
                    Some(Ok(user)) => {
                        patch.assignee_id = Some(Some(user.id.clone()));
                        resolved_assignee = Some(user);
                        Box::pin(target_client.edit_issue(&key, &patch, edit))
                            .await
                            .map_err(format_error)?
                    }
                    Some(Err(ambig)) => return Err(format_error(ambig)),
                    None => return Err(format_error(err)),
                }
            } else {
                return Err(format_error(err));
            }
        }
    };
    let _ = storage.upsert_issue_detail_for_site(&target_site, &detail);
    let mut payload = json!({
        "ok": true,
        "site_id": target_site,
        "issue": if compact { detail.write_output() } else { detail.output(false) },
    });
    if let Some(user) = resolved_assignee {
        payload["resolved_assignee"] = json!({
            "id": user.id,
            "display_name": user.display_name,
        });
    }
    Ok(payload)
}

pub(in crate::mcp) async fn list_jira_transitions(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let key = args.required_str("key")?;
    let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let transitions = target_client
        .list_transitions(&key)
        .await
        .map_err(format_error)?;
    Ok(json!({ "site_id": target_site, "key": key, "transitions": transitions }))
}

pub(in crate::mcp) async fn transition_jira_issue(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let key = args.required_str("key")?;
    let transition = args.required_str("transition")?;
    let comment = args.optional_text("comment_markdown")?;
    let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let executed = target_client
        .transition_issue(&key, &transition, comment.as_deref())
        .await
        .map_err(format_error)?;
    refresh_mcp_issue_cache(&target_client, storage, &target_site, &key).await;
    let transition_id = executed
        .as_ref()
        .map(|t| t.id.as_str())
        .unwrap_or(transition.as_str());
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
    Ok(payload)
}

pub(in crate::mcp) async fn assign_jira_issue(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let key = args.required_str("key")?;
    // Absent is an error, not "unassign": only an explicit null unassigns.
    let raw_assignee = args
        .optional_nullable_str("assignee_id")?
        .ok_or_else(|| ASSIGNEE_REQUIRED.to_string())?;
    let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let (mut resolved, raw_for_fallback) = match raw_assignee.as_deref() {
        None => (None, None),
        Some(v) if v.eq_ignore_ascii_case("me") => {
            let me = target_client
                .get_myself_cached()
                .await
                .map_err(format_error)?;
            (Some(me.id), None)
        }
        Some(v) => (Some(v.to_string()), Some(v.to_string())),
    };
    let mut resolved_assignee = None;
    if let Err(err) = Box::pin(target_client.assign_issue(&key, resolved.as_deref())).await {
        if let Some(raw) = raw_for_fallback.as_deref() {
            match Box::pin(resolve_rejected_assignee(
                &target_client,
                &key,
                raw,
                &err,
                false,
            ))
            .await
            {
                Some(Ok(user)) => {
                    resolved = Some(user.id.clone());
                    resolved_assignee = Some(user);
                    Box::pin(target_client.assign_issue(&key, resolved.as_deref()))
                        .await
                        .map_err(format_error)?;
                }
                Some(Err(ambig)) => return Err(format_error(ambig)),
                None => return Err(format_error(err)),
            }
        } else {
            return Err(format_error(err));
        }
    }
    refresh_mcp_issue_cache(&target_client, storage, &target_site, &key).await;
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
    Ok(payload)
}

pub(in crate::mcp) async fn add_jira_comment(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let key = args.required_str("key")?;
    let body_markdown = args.required_text("body_markdown")?;
    let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let comment = target_client
        .add_issue_comment(&key, &body_markdown)
        .await
        .map_err(format_error)?;
    if storage
        .get_issue_detail_for_site(&target_site, &key)
        .ok()
        .flatten()
        .is_some()
    {
        let _ = storage.append_issue_comment_for_site(&target_site, &key, &comment);
    } else {
        refresh_mcp_issue_cache(&target_client, storage, &target_site, &key).await;
    }
    Ok(json!({ "ok": true, "site_id": target_site, "comment": comment }))
}

pub(in crate::mcp) async fn upload_jira_attachment(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let key = args.required_str("key")?;
    let path = args.required_str("path")?;
    let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    let uploaded = target_client
        .upload_issue_attachment(&key, Path::new(&path))
        .await
        .map_err(format_error)?;
    refresh_mcp_issue_cache(&target_client, storage, &target_site, &key).await;
    Ok(json!({ "ok": true, "site_id": target_site, "key": key, "attachments": uploaded }))
}

pub(in crate::mcp) async fn delete_jira_issue(ctx: &McpContext<'_>) -> Result<Value, String> {
    let config = ctx.config;
    let client = ctx.client;
    let storage = ctx.storage;
    let args = &ctx.args;
    let site_arg = &ctx.site_arg;
    let key = args.required_str("key")?;
    let (target_site, target_client) = resolve_mcp_client(config, client, site_arg.as_deref())?;
    target_client
        .delete_issue(&key)
        .await
        .map_err(format_error)?;
    let _ = storage.delete_issue_for_site(&target_site, &key);
    Ok(json!({ "ok": true, "site_id": target_site, "key": key }))
}
