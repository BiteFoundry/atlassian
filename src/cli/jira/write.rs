//! Write Jira issue CLI handlers (`create`, `edit`, `transition`, `assign`, `comment`, `attach`, `download`, `delete`).

use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::json;

use crate::{
    atlassian::body::BodyEdit,
    config::{self, AppConfig},
    img_preview,
    models::{IssueUpdate, OutgoingIssue},
    resolver::resolve_rejected_assignee,
    storage::Storage,
};

use super::{
    super::{
        args::EditBodyArgs,
        format::{delete_gate, print_edit_preview, prompt_line, select_attachment},
        runtime::{open_client, open_runtime},
    },
    refresh_cli_issue_cache,
};
use bitefoundry_runtime::cli::read_text_input;

pub(super) struct IssueCreateArgs<'a> {
    pub(super) project: Option<&'a str>,
    pub(super) issue_type: &'a str,
    pub(super) summary: &'a str,
    pub(super) body: Option<&'a str>,
    pub(super) body_file: Option<&'a Path>,
    pub(super) priority: Option<&'a str>,
    pub(super) assignee: Option<&'a str>,
    pub(super) labels: Vec<String>,
    pub(super) parent: Option<&'a str>,
    pub(super) json_out: bool,
    pub(super) full: bool,
}

pub(super) struct IssueEditArgs<'a> {
    pub(super) key: &'a str,
    pub(super) summary: Option<String>,
    pub(super) body: EditBodyArgs,
    pub(super) priority: Option<String>,
    pub(super) assignee: Option<String>,
    pub(super) labels: Option<Vec<String>>,
    pub(super) json_out: bool,
    pub(super) full: bool,
}

pub(super) async fn cmd_issue_create(cfg: &AppConfig, args: IssueCreateArgs<'_>) -> Result<()> {
    let IssueCreateArgs {
        project,
        issue_type,
        summary,
        body,
        body_file,
        priority,
        assignee,
        labels,
        parent,
        json_out,
        full,
    } = args;
    let project_key = project
        .or(cfg.default_project.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("Project key is required (`--project <KEY>` or config `default_project`).")?;
    let description_markdown = read_text_input(body, body_file)?.unwrap_or_default();

    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let site_id = client.site_id();
    let (assignee_id, raw_assignee) = match assignee.map(str::trim) {
        Some(v) if v.eq_ignore_ascii_case("me") => (Some(client.get_myself().await?.id), None),
        Some(v) if !v.is_empty() => (Some(v.to_string()), Some(v.to_string())),
        _ => (None, None),
    };

    let mut req = OutgoingIssue {
        project_key: project_key.to_string(),
        issue_type: issue_type.to_string(),
        summary: summary.to_string(),
        description_markdown,
        priority: priority.map(str::to_string),
        assignee_id,
        labels,
        parent_key: parent.map(str::to_string),
    };
    let mut resolved_assignee = None;
    let created = match client.create_issue(&req).await {
        Ok(created) => created,
        Err(err) => {
            if let Some(raw) = raw_assignee.as_deref() {
                match resolve_rejected_assignee(&client, project_key, raw, &err, true).await {
                    Some(Ok(user)) => {
                        req.assignee_id = Some(user.id.clone());
                        resolved_assignee = Some(user);
                        client.create_issue(&req).await?
                    }
                    Some(Err(ambig)) => return Err(ambig),
                    None => return Err(err),
                }
            } else {
                return Err(err);
            }
        }
    };
    let _ = storage.upsert_issue_detail_for_site(site_id, &created);

    if json_out {
        let mut payload = json!({
            "ok": true,
            "site_id": site_id,
            "issue": if full { created.output(false) } else { created.write_output() },
        });
        if let Some(user) = resolved_assignee {
            payload["resolved_assignee"] = json!({
                "id": user.id,
                "display_name": user.display_name,
            });
        }
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!(
            "Issue created: {} — {} ({})",
            created.summary.key, created.summary.summary, created.summary.web_url
        );
    }
    Ok(())
}

pub(super) async fn cmd_issue_edit(cfg: &AppConfig, args: IssueEditArgs<'_>) -> Result<()> {
    let IssueEditArgs {
        key,
        summary,
        body,
        priority,
        assignee,
        labels,
        json_out,
        full,
    } = args;
    let dry_run = body.dry_run;
    let (full_body, append, replacement) = body.read()?;
    let edit = BodyEdit::from_inputs(
        full_body.as_deref(),
        append.as_deref(),
        replacement.as_ref(),
        None,
    )?;
    if summary.is_none()
        && edit.is_none()
        && priority.is_none()
        && assignee.is_none()
        && labels.is_none()
    {
        bail!("Specify at least one field to update (`--summary`, `--body`, `--append`, `--replace`, etc.).");
    }

    let (_auth, client) = open_client(cfg, true)?;
    let site_id = client.site_id();
    let (assignee_id, raw_assignee) = match assignee.as_deref().map(str::trim) {
        None => (None, None),
        Some("") | Some("none") | Some("unassign") => (Some(None), None),
        Some(v) if v.eq_ignore_ascii_case("me") => {
            (Some(Some(client.get_myself().await?.id)), None)
        }
        Some(v) => (Some(Some(v.to_string())), Some(v.to_string())),
    };

    let mut patch = IssueUpdate {
        summary,
        description_markdown: None,
        priority,
        assignee_id,
        labels,
        expected_updated: None,
    };
    if dry_run {
        let preview = client.preview_issue_edit(key, &patch, edit).await?;
        return print_edit_preview(site_id, preview);
    }
    let storage = Storage::open(&config::cache_db_path(&cfg.profile))?;
    let mut resolved_assignee = None;
    let updated = match client.edit_issue(key, &patch, edit).await {
        Ok(updated) => updated,
        Err(err) => {
            if let Some(raw) = raw_assignee.as_deref() {
                match resolve_rejected_assignee(&client, key, raw, &err, true).await {
                    Some(Ok(user)) => {
                        patch.assignee_id = Some(Some(user.id.clone()));
                        resolved_assignee = Some(user);
                        client.edit_issue(key, &patch, edit).await?
                    }
                    Some(Err(ambig)) => return Err(ambig),
                    None => return Err(err),
                }
            } else {
                return Err(err);
            }
        }
    };
    let _ = storage.upsert_issue_detail_for_site(site_id, &updated);

    if json_out {
        let mut payload = json!({
            "ok": true,
            "site_id": site_id,
            "issue": if full { updated.output(false) } else { updated.write_output() },
        });
        if let Some(user) = resolved_assignee {
            payload["resolved_assignee"] = json!({
                "id": user.id,
                "display_name": user.display_name,
            });
        }
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!(
            "Issue updated: {} — {}",
            updated.summary.key, updated.summary.summary
        );
    }
    Ok(())
}

pub(super) async fn cmd_issue_transition(
    cfg: &AppConfig,
    key: &str,
    status: Option<&str>,
    comment: Option<&str>,
    list: bool,
    json_out: bool,
) -> Result<()> {
    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let site_id = client.site_id();

    let Some(target) = status.filter(|_| !list) else {
        let transitions = client.list_transitions(key).await?;
        if json_out {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({ "key": key, "transitions": transitions }))?
            );
        } else if transitions.is_empty() {
            println!("{key}: no available transitions.");
        } else {
            println!("{key} available transitions:");
            for t in transitions {
                println!("  [{}] {} -> {}", t.id, t.name, t.to_status.name);
            }
        }
        return Ok(());
    };

    let executed = client.transition_issue(key, target, comment).await?;
    refresh_cli_issue_cache(&client, &storage, key).await;

    if json_out {
        let transition_id = executed
            .as_ref()
            .map(|t| t.id.as_str())
            .unwrap_or_else(|| target.trim());
        let mut payload = json!({
            "ok": true,
            "site_id": site_id,
            "key": key,
            "transition": target,
            "transition_id": transition_id,
        });
        if let Some(tr) = executed {
            payload["to_status"] = json!(tr.to_status.name);
        }
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!("{key}: transitioned to '{target}'.");
    }
    Ok(())
}

pub(super) async fn cmd_issue_assign(
    cfg: &AppConfig,
    key: &str,
    to: Option<&str>,
    unassign: bool,
    json_out: bool,
) -> Result<()> {
    if !unassign && to.is_none() {
        bail!("Specify `--to <USER_OR_ME>` or `--unassign`.");
    }
    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let site_id = client.site_id();
    let (mut target_id, raw_assignee) = if unassign {
        (None, None)
    } else {
        let Some(raw) = to.map(str::trim) else {
            bail!("Specify `--to <USER_OR_ME>` or `--unassign`.");
        };
        if raw.eq_ignore_ascii_case("me") {
            (Some(client.get_myself().await?.id), None)
        } else {
            (
                Some(raw.to_string()),
                (!raw.is_empty()).then(|| raw.to_string()),
            )
        }
    };

    let mut resolved_assignee = None;
    if let Err(err) = client.assign_issue(key, target_id.as_deref()).await {
        if let Some(raw) = raw_assignee.as_deref() {
            match resolve_rejected_assignee(&client, key, raw, &err, false).await {
                Some(Ok(user)) => {
                    target_id = Some(user.id.clone());
                    resolved_assignee = Some(user);
                    client.assign_issue(key, target_id.as_deref()).await?;
                }
                Some(Err(ambig)) => return Err(ambig),
                None => return Err(err),
            }
        } else {
            return Err(err);
        }
    }
    refresh_cli_issue_cache(&client, &storage, key).await;

    if json_out {
        let mut payload = json!({
            "ok": true,
            "site_id": site_id,
            "key": key,
            "assignee_id": target_id,
        });
        if let Some(user) = resolved_assignee {
            payload["resolved_assignee"] = json!({
                "id": user.id,
                "display_name": user.display_name,
            });
        }
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else if let Some(user) = resolved_assignee {
        println!("{key}: assigned to '{}' ({}).", user.display_name, user.id);
    } else if let Some(uid) = target_id {
        println!("{key}: assigned to '{uid}'.");
    } else {
        println!("{key}: unassigned.");
    }
    Ok(())
}

pub(super) async fn cmd_issue_comment(
    cfg: &AppConfig,
    key: &str,
    body: &str,
    json_out: bool,
) -> Result<()> {
    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let comment = client.add_issue_comment(key, body).await?;
    let site_id = client.site_id();
    if storage
        .get_issue_detail_for_site(site_id, key)
        .ok()
        .flatten()
        .is_some()
    {
        let _ = storage.append_issue_comment_for_site(site_id, key, &comment);
    } else {
        refresh_cli_issue_cache(&client, &storage, key).await;
    }
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "ok": true, "comment": comment }))?
        );
    } else {
        println!("{key}: comment added (id={}).", comment.id);
    }
    Ok(())
}

pub(super) async fn cmd_issue_attach(
    cfg: &AppConfig,
    key: &str,
    file: &Path,
    json_out: bool,
) -> Result<()> {
    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let uploaded = client.upload_issue_attachment(key, file).await?;
    let site_id = client.site_id();
    if !uploaded.is_empty()
        && storage
            .get_issue_detail_for_site(site_id, key)
            .ok()
            .flatten()
            .is_some()
    {
        let _ = storage.append_issue_attachments_for_site(site_id, key, &uploaded);
    } else {
        refresh_cli_issue_cache(&client, &storage, key).await;
    }
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &json!({ "ok": true, "key": key, "attachments": uploaded })
            )?
        );
    } else {
        println!(
            "{key}: attached '{}' ({} file(s)).",
            file.display(),
            uploaded.len()
        );
    }
    Ok(())
}

pub(super) async fn cmd_issue_download(
    cfg: &AppConfig,
    key: &str,
    attachment_id: Option<&str>,
    dir: Option<&Path>,
    json_out: bool,
) -> Result<()> {
    let (_auth, client, _storage) = open_runtime(cfg, true)?;
    let attachments = client.list_issue_attachments(key).await?;
    let attachment = select_attachment(&attachments, attachment_id)
        .with_context(|| format!("No attachment found to download on issue {key}."))?;
    let dest_dir = dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| cfg.resolved_download_dir());
    let downloaded = client.download_attachment(attachment, &dest_dir).await?;

    if json_out {
        let abs_path = crate::mcp::normalize_abs_path(&downloaded.path);
        let is_image =
            img_preview::is_image_attachment(&downloaded.mime_type, &downloaded.filename);
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "path": abs_path,
                "file_name": downloaded.filename,
                "mime_type": downloaded.mime_type,
                "size_bytes": downloaded.size,
                "is_image": is_image,
                "file": downloaded,
            }))?
        );
    } else {
        println!(
            "Downloaded: {} ({} bytes)",
            downloaded.path.display(),
            downloaded.size
        );
    }
    Ok(())
}

pub(super) async fn cmd_issue_delete(
    cfg: &AppConfig,
    key: &str,
    yes: bool,
    json_out: bool,
) -> Result<()> {
    let answer = if !yes && !json_out {
        Some(prompt_line(&format!("Delete Jira issue '{key}'? [y/N]: "))?)
    } else {
        None
    };
    delete_gate(yes, json_out, answer.as_deref())?;

    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let site_id = client.site_id();
    client.delete_issue(key).await?;
    let _ = storage.delete_issue_for_site(site_id, key);

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "ok": true, "site_id": site_id, "key": key }))?
        );
    } else {
        println!("Deleted Jira issue '{key}'.");
    }
    Ok(())
}
