//! Write and workflow Confluence CLI handlers (`create`, `edit`, `move`, `labels`, `comment`, `attach`, `download`, `delete`).

use std::path::Path;

use anyhow::{Context, Result};
use serde_json::json;

use crate::{
    atlassian::body::{BodyEdit, SectionReplacement},
    config::{self, AppConfig},
    img_preview,
    models::OutgoingPage,
    storage::Storage,
};

use super::{
    super::{
        args::{ConfluenceWorkflow, PageBodyArgs},
        format::{delete_gate, print_edit_preview, prompt_line, select_attachment},
        runtime::{open_client, open_runtime},
    },
    refresh_cli_page_cache,
};
use bitefoundry_runtime::cli::read_text_input;

pub(super) struct PageCreateArgs<'a> {
    pub(super) space: Option<&'a str>,
    pub(super) parent: Option<&'a str>,
    pub(super) title: &'a str,
    pub(super) body: Option<&'a str>,
    pub(super) body_file: Option<&'a Path>,
    pub(super) json_out: bool,
    pub(super) full: bool,
}

pub(super) struct PageEditArgs<'a> {
    pub(super) page_id: &'a str,
    pub(super) title: Option<String>,
    pub(super) body: PageBodyArgs,
    pub(super) prev_version: Option<i32>,
    pub(super) message: Option<String>,
    pub(super) json_out: bool,
    pub(super) full: bool,
}

pub(super) async fn cmd_page_create(cfg: &AppConfig, args: PageCreateArgs<'_>) -> Result<()> {
    let PageCreateArgs {
        space,
        parent,
        title,
        body,
        body_file,
        json_out,
        full,
    } = args;
    let space_id_or_key = space
        .or(cfg.default_space_key.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("Space key or ID is required (`--space <KEY_OR_ID>`).")?;
    let body_markdown = read_text_input(body, body_file)?.unwrap_or_default();

    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let site_id = client.site_id();
    let req = OutgoingPage {
        space_id_or_key: space_id_or_key.to_string(),
        parent_id: parent.map(str::to_string),
        title: title.to_string(),
        body_markdown,
    };
    let created = client.create_page(&req).await?;
    let _ = storage.upsert_page_detail_for_site(site_id, &created);

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "site_id": site_id,
                "page": if full { created.output(false) } else { created.write_output() },
            }))?
        );
    } else {
        println!(
            "Page created: [{}] {} ({})",
            created.summary.id, created.summary.title, created.summary.web_url
        );
    }
    Ok(())
}

pub(super) async fn dispatch_confluence_workflow(
    cfg: &AppConfig,
    command: ConfluenceWorkflow,
) -> Result<()> {
    let (_, client, storage) = open_runtime(cfg, true)?;
    let site_id = client.site_id();
    let (result, json_out, message) = match command {
        ConfluenceWorkflow::Move {
            page_id,
            parent_id,
            prev_version,
            json,
        } => {
            let page = client.move_page(&page_id, &parent_id, prev_version).await?;
            refresh_cli_page_cache(&client, &storage, &page_id).await;
            (
                json!({"ok": true, "site_id": site_id, "page": page}),
                json,
                format!("Page {page_id}: moved under parent {parent_id}"),
            )
        }
        ConfluenceWorkflow::Labels {
            page_id,
            add,
            remove,
            json,
        } => {
            let result = if let Some(label) = remove {
                client.remove_page_label(&page_id, &label).await?;
                json!({"ok": true, "site_id": site_id, "page_id": page_id, "removed": label.trim()})
            } else {
                let added = client.add_page_labels(&page_id, &add).await?;
                json!({"ok": true, "site_id": site_id, "page_id": page_id, "added": added})
            };
            refresh_cli_page_cache(&client, &storage, &page_id).await;
            (result, json, format!("Page {page_id}: labels updated"))
        }
    };
    if json_out {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!("{message}");
    }
    Ok(())
}

pub(super) async fn cmd_page_edit(cfg: &AppConfig, args: PageEditArgs<'_>) -> Result<()> {
    let PageEditArgs {
        page_id,
        title,
        body,
        prev_version,
        message,
        json_out,
        full,
    } = args;
    let dry_run = body.body.dry_run;
    let (full_body, append, replacement) = body.body.read()?;
    let section = match (body.replace_section, body.replace_section_file) {
        (Some(values), _) => {
            let mut values = values.into_iter();
            Some(SectionReplacement {
                heading: values.next().expect("clap requires HEADING"),
                markdown: values.next().expect("clap requires MARKDOWN"),
            })
        }
        (None, Some(values)) => {
            let mut values = values.into_iter();
            let heading = values.next().expect("clap requires HEADING");
            let path = values.next().expect("clap requires FILE");
            let markdown = read_text_input(None, Some(Path::new(&path)))?.unwrap_or_default();
            Some(SectionReplacement { heading, markdown })
        }
        (None, None) => None,
    };
    let edit = BodyEdit::from_inputs(
        full_body.as_deref(),
        append.as_deref(),
        replacement.as_ref(),
        section.as_ref(),
    )?;
    let (_auth, client) = open_client(cfg, true)?;
    let site_id = client.site_id();
    if dry_run {
        let preview = client
            .preview_page_edit(page_id, title, edit, prev_version, message)
            .await?;
        return print_edit_preview(site_id, preview);
    }
    let storage = Storage::open(&config::cache_db_path(&cfg.profile))?;
    let updated = client
        .edit_page(page_id, title, edit, prev_version, message)
        .await?;
    let _ = storage.upsert_page_detail_for_site(site_id, &updated);

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "site_id": site_id,
                "page": if full { updated.output(false) } else { updated.write_output() },
            }))?
        );
    } else {
        println!(
            "Page updated: [{}] {} (v{})",
            updated.summary.id, updated.summary.title, updated.summary.version_number
        );
    }
    Ok(())
}

pub(super) async fn cmd_page_comment(
    cfg: &AppConfig,
    page_id: &str,
    body: &str,
    json_out: bool,
) -> Result<()> {
    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let comment = client.add_page_comment(page_id, body).await?;
    let site_id = client.site_id();
    if storage
        .get_page_detail_for_site(site_id, page_id)
        .ok()
        .flatten()
        .is_some()
    {
        let _ = storage.append_page_comment_for_site(site_id, page_id, &comment);
    } else {
        refresh_cli_page_cache(&client, &storage, page_id).await;
    }
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "ok": true, "comment": comment }))?
        );
    } else {
        println!("Page {page_id}: comment added (id={}).", comment.id);
    }
    Ok(())
}

pub(super) async fn cmd_page_attach(
    cfg: &AppConfig,
    page_id: &str,
    file: &Path,
    json_out: bool,
) -> Result<()> {
    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let uploaded = client.upload_page_attachment(page_id, file).await?;
    let site_id = client.site_id();
    if !uploaded.is_empty()
        && storage
            .get_page_detail_for_site(site_id, page_id)
            .ok()
            .flatten()
            .is_some()
    {
        let _ = storage.append_page_attachments_for_site(site_id, page_id, &uploaded);
    } else {
        refresh_cli_page_cache(&client, &storage, page_id).await;
    }
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &json!({ "ok": true, "page_id": page_id, "attachments": uploaded })
            )?
        );
    } else {
        println!(
            "Page {page_id}: attached '{}' ({} file(s)).",
            file.display(),
            uploaded.len()
        );
    }
    Ok(())
}

pub(super) async fn cmd_page_download(
    cfg: &AppConfig,
    page_id: &str,
    attachment_id: Option<&str>,
    dir: Option<&Path>,
    json_out: bool,
) -> Result<()> {
    let (_auth, client, _storage) = open_runtime(cfg, true)?;
    let attachments = client.list_page_attachments(page_id).await?;
    let attachment = select_attachment(&attachments, attachment_id)
        .with_context(|| format!("No attachment found to download on page {page_id}."))?;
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

pub(super) async fn cmd_page_delete(
    cfg: &AppConfig,
    page_id: &str,
    yes: bool,
    json_out: bool,
) -> Result<()> {
    let answer = if !yes && !json_out {
        Some(prompt_line(&format!(
            "Delete Confluence page '{page_id}'? [y/N]: "
        ))?)
    } else {
        None
    };
    delete_gate(yes, json_out, answer.as_deref())?;

    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let site_id = client.site_id();
    client.delete_page(page_id).await?;
    let _ = storage.delete_page_for_site(site_id, page_id);

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &json!({ "ok": true, "site_id": site_id, "page_id": page_id })
            )?
        );
    } else {
        println!("Deleted Confluence page '{page_id}'.");
    }
    Ok(())
}
