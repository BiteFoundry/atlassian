//! Terminal formatting, Kanban board renderer, and interactive confirmation helpers.

mod ansi;
mod board;
mod plain;

use std::{
    io::{self, Write},
    path::Path,
};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::models::AttachmentItem;

#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use ansi::{format_issue_ansi, format_page_ansi};
pub(super) use ansi::{print_issue_detail_ansi, print_page_detail_ansi};
#[allow(unused_imports)]
pub(crate) use ansi::{render_issue_print_lines, render_page_print_lines};
pub(crate) use board::format_kanban_board;
pub(super) use plain::{print_issue_detail, print_page_detail, render_attachments_preview};

pub(super) const DELETE_JSON_REQUIRES_YES: &str = "Deleting in --json mode requires passing --yes.";

pub(super) fn print_edit_preview(site_id: &str, preview: Value) -> Result<()> {
    println!(
        "{}",
        serde_json::to_string_pretty(
            &json!({ "ok": true, "site_id": site_id, "dry_run": true, "preview": preview })
        )?
    );
    Ok(())
}

pub(crate) fn delete_gate(yes: bool, json: bool, answer: Option<&str>) -> Result<()> {
    if yes {
        return Ok(());
    }
    if json {
        bail!("{DELETE_JSON_REQUIRES_YES}");
    }
    let answer = answer.context("No confirmation received; item was not deleted.")?;
    let trimmed = answer.trim();
    if !trimmed.eq_ignore_ascii_case("y") && !trimmed.eq_ignore_ascii_case("yes") {
        bail!("Cancelled; item was not deleted.");
    }
    Ok(())
}

pub(super) fn read_body_arg(
    body: Option<&str>,
    body_file: Option<&Path>,
) -> Result<Option<String>> {
    match (body, body_file) {
        (Some(_), Some(_)) => bail!("`--body` and `--body-file` cannot be used together."),
        (Some(b), None) => Ok(Some(b.to_string())),
        (None, Some(path)) => {
            let content = std::fs::read_to_string(path)
                .with_context(|| format!("Failed to read body file: {}", path.display()))?;
            Ok(Some(content))
        }
        (None, None) => Ok(None),
    }
}

pub(super) fn prompt_line(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    let n = io::stdin().read_line(&mut line)?;
    if n == 0 {
        bail!("Standard input is closed.");
    }
    Ok(line.trim().to_string())
}

pub(super) fn select_attachment<'a>(
    attachments: &'a [AttachmentItem],
    attachment_id: Option<&str>,
) -> Option<&'a AttachmentItem> {
    if let Some(id) = attachment_id {
        attachments.iter().find(|a| a.id == id || a.filename == id)
    } else {
        attachments.first()
    }
}

pub(crate) fn looks_like_jira_key(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some((prefix, num)) = trimmed.split_once('-') else {
        return false;
    };
    !prefix.is_empty()
        && prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !num.is_empty()
        && num.chars().all(|c| c.is_ascii_digit())
}
