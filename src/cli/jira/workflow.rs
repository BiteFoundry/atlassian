//! Jira workflow CLI handlers (`parent`, `custom-fields`, `link`, `move-to-sprint`, `log-work`).

use anyhow::{Context, Result};
use bitefoundry_runtime::cli::read_text_input;
use futures_util::{stream, StreamExt};
use serde_json::{json, Map, Value};

use crate::config::AppConfig;

use super::{
    super::{args::JiraWorkflow, runtime::open_runtime},
    refresh_cli_issue_cache,
};

pub(super) async fn dispatch_jira_workflow(cfg: &AppConfig, command: JiraWorkflow) -> Result<()> {
    let (_, client, storage) = open_runtime(cfg, true)?;
    let site_id = client.site_id();
    let (result, json_out, message) = match command {
        JiraWorkflow::Parent {
            key,
            parent_key,
            json,
        } => {
            let parent = client.set_issue_parent(&key, &parent_key).await?;
            refresh_cli_issue_cache(&client, &storage, &key).await;
            (
                json!({"ok": true, "site_id": site_id, "key": key, "parent_key": parent}),
                json,
                format!("{key}: set parent to {parent}"),
            )
        }
        JiraWorkflow::CustomFields {
            key,
            fields_json,
            fields_file,
            json,
        } => {
            let text = read_text_input(fields_json.as_deref(), fields_file.as_deref())?
                .context("provide --fields-json or --fields-file")?;
            let fields: Map<String, Value> =
                serde_json::from_str(&text).context("custom fields must be a JSON object")?;
            let updated = client.edit_issue_custom_fields(&key, &fields).await?;
            refresh_cli_issue_cache(&client, &storage, &key).await;
            (
                json!({"ok": true, "site_id": site_id, "key": key, "custom_fields": updated}),
                json,
                format!("{key}: updated {} custom field(s)", updated.len()),
            )
        }
        JiraWorkflow::Link {
            inward_key,
            outward_key,
            link_type,
            json,
        } => {
            let link = client
                .create_issue_link(&inward_key, &outward_key, &link_type)
                .await?;
            tokio::join!(
                refresh_cli_issue_cache(&client, &storage, &inward_key),
                refresh_cli_issue_cache(&client, &storage, &outward_key),
            );
            (
                json!({"ok": true, "site_id": site_id, "link": link}),
                json,
                format!(
                    "{inward_key} ↔ {outward_key}: link created ({})",
                    link["id"]
                ),
            )
        }
        JiraWorkflow::MoveToSprint {
            sprint_id,
            keys,
            json,
        } => {
            let confirmed = client.move_issues_to_sprint(sprint_id, &keys).await?;
            stream::iter(&confirmed)
                .map(|key| refresh_cli_issue_cache(&client, &storage, key))
                .buffer_unordered(4)
                .for_each(|()| async {})
                .await;
            (
                json!({"ok": true, "site_id": site_id, "sprint_id": sprint_id, "issue_keys": confirmed}),
                json,
                format!("Sprint {sprint_id}: moved {} issue(s)", confirmed.len()),
            )
        }
        JiraWorkflow::LogWork {
            key,
            seconds,
            started,
            comment,
            comment_file,
            json,
        } => {
            let comment = read_text_input(comment.as_deref(), comment_file.as_deref())?;
            let log = client
                .log_issue_work(&key, seconds, started.as_deref(), comment.as_deref())
                .await?;
            (
                json!({"ok": true, "site_id": site_id, "key": key, "worklog": log}),
                json,
                format!("{key}: logged {seconds}s of work ({})", log["id"]),
            )
        }
    };
    if json_out {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!("{message}");
    }
    Ok(())
}
