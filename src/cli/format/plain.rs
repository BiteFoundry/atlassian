//! Plain-text detail formatters and attachment preview renderer.

use crate::{
    atlassian::AtlassianClient,
    img_preview,
    models::{AttachmentItem, IssueDetail, PageDetail},
    safe_text::{sanitize_terminal_inline, sanitize_terminal_text},
};

pub(in crate::cli) fn print_issue_detail(detail: &IssueDetail) {
    let s = &detail.summary;
    println!(
        "{} — {}",
        sanitize_terminal_inline(&s.key),
        sanitize_terminal_inline(&s.summary)
    );
    println!(
        "Status: [{}] ({}) · Type: {} · Priority: {}",
        sanitize_terminal_inline(&s.status.name),
        s.status.category.badge_label(),
        sanitize_terminal_inline(&s.issue_type.name),
        s.priority
            .as_ref()
            .map(|p| sanitize_terminal_inline(&p.name))
            .unwrap_or(std::borrow::Cow::Borrowed("-"))
    );
    println!(
        "Assignee: {} · Reporter: {} · Sprint: {}",
        s.assignee
            .as_ref()
            .map(|u| sanitize_terminal_inline(&u.display_name))
            .unwrap_or(std::borrow::Cow::Borrowed("Unassigned")),
        s.reporter
            .as_ref()
            .map(|u| sanitize_terminal_inline(&u.display_name))
            .unwrap_or(std::borrow::Cow::Borrowed("-")),
        s.sprint_name
            .as_deref()
            .map(sanitize_terminal_inline)
            .unwrap_or(std::borrow::Cow::Borrowed("-"))
    );
    if !s.labels.is_empty() {
        let labels: Vec<_> = s
            .labels
            .iter()
            .map(|l| sanitize_terminal_inline(l))
            .collect();
        println!("Labels: {}", labels.join(", "));
    }
    if !s.web_url.is_empty() {
        println!("URL: {}", sanitize_terminal_inline(&s.web_url));
    }

    if !detail.description_markdown.trim().is_empty() {
        println!(
            "\n--- Description ---\n{}",
            sanitize_terminal_text(detail.description_markdown.trim())
        );
    }
    if !detail.subtasks.is_empty() {
        println!("\n--- Subtasks ({}) ---", detail.subtasks.len());
        for sub in &detail.subtasks {
            println!(
                "  {} [{}] {}",
                sanitize_terminal_inline(&sub.key),
                sanitize_terminal_inline(&sub.status.name),
                sanitize_terminal_inline(&sub.summary)
            );
        }
    }
    if !detail.linked_pages.is_empty() {
        println!(
            "\n--- Linked Confluence Pages ({}) ---",
            detail.linked_pages.len()
        );
        for page in &detail.linked_pages {
            println!(
                "  [{}] {} ({})",
                sanitize_terminal_inline(&page.page_id),
                sanitize_terminal_inline(&page.title),
                sanitize_terminal_inline(&page.web_url)
            );
        }
    }
    if !detail.attachments.is_empty() {
        println!("\n--- Attachments ({}) ---", detail.attachments.len());
        for att in &detail.attachments {
            println!(
                "  [{}] {} ({}, {}B)",
                sanitize_terminal_inline(&att.id),
                sanitize_terminal_inline(&att.filename),
                sanitize_terminal_inline(&att.mime_type),
                att.size
            );
        }
    }
    if !detail.comments.is_empty() {
        println!("\n--- Comments ({}) ---", detail.comments.len());
        for c in &detail.comments {
            println!(
                "  [{}] {}:",
                sanitize_terminal_inline(&c.created_at),
                sanitize_terminal_inline(&c.author.display_name)
            );
            for line in sanitize_terminal_text(&c.body_markdown).lines() {
                println!("    {line}");
            }
        }
    }
}

pub(in crate::cli) fn print_page_detail(detail: &PageDetail) {
    let s = &detail.summary;
    println!(
        "[{}] {} (v{})",
        sanitize_terminal_inline(&s.id),
        sanitize_terminal_inline(&s.title),
        s.version_number
    );
    println!(
        "Space: {} · Author: {} · Updated: {}",
        sanitize_terminal_inline(&s.space_key),
        s.author_name
            .as_deref()
            .map(sanitize_terminal_inline)
            .unwrap_or(std::borrow::Cow::Borrowed("-")),
        sanitize_terminal_inline(&s.updated_at)
    );
    if !detail.ancestors.is_empty() {
        let trail: Vec<_> = detail
            .ancestors
            .iter()
            .map(|a| sanitize_terminal_inline(&a.title))
            .collect();
        println!("Path: {}", trail.join(" > "));
    }
    if !detail.labels.is_empty() {
        let labels: Vec<_> = detail
            .labels
            .iter()
            .map(|l| sanitize_terminal_inline(l))
            .collect();
        println!("Labels: {}", labels.join(", "));
    }
    if !s.web_url.is_empty() {
        println!("URL: {}", sanitize_terminal_inline(&s.web_url));
    }
    if !detail.body_markdown.trim().is_empty() {
        println!(
            "\n--- Body ---\n{}",
            sanitize_terminal_text(detail.body_markdown.trim())
        );
    }
    if !detail.linked_issue_keys.is_empty() {
        let keys: Vec<_> = detail
            .linked_issue_keys
            .iter()
            .map(|k| sanitize_terminal_inline(k))
            .collect();
        println!("\n--- Linked Jira Issues ---\n  {}", keys.join(", "));
    }
    if !detail.attachments.is_empty() {
        println!("\n--- Attachments ({}) ---", detail.attachments.len());
        for att in &detail.attachments {
            println!(
                "  [{}] {} ({}, {}B)",
                sanitize_terminal_inline(&att.id),
                sanitize_terminal_inline(&att.filename),
                sanitize_terminal_inline(&att.mime_type),
                att.size
            );
        }
    }
    if !detail.comments.is_empty() {
        println!("\n--- Comments ({}) ---", detail.comments.len());
        for c in &detail.comments {
            println!(
                "  [{}] {}:",
                sanitize_terminal_inline(&c.created_at),
                sanitize_terminal_inline(&c.author_name)
            );
            for line in sanitize_terminal_text(&c.body_markdown).lines() {
                println!("    {line}");
            }
        }
    }
}

pub(in crate::cli) async fn render_attachments_preview(
    client: &AtlassianClient,
    attachments: &[AttachmentItem],
    cols: Option<u16>,
    rows: Option<u16>,
) {
    for att in attachments {
        if !img_preview::is_image_attachment(&att.mime_type, &att.filename) {
            continue;
        }
        let safe_name = sanitize_terminal_inline(&att.filename);
        match client.fetch_attachment_bytes(att).await {
            Ok(bytes) => {
                match img_preview::render_for_stdout(&bytes, cols.unwrap_or(64), rows.unwrap_or(18))
                {
                    Ok(rendered) => {
                        println!("\n[Image preview: {safe_name}]");
                        println!("{rendered}");
                    }
                    Err(err) => {
                        eprintln!("Skipped image rendering ({safe_name}): {err:#}");
                    }
                }
            }
            Err(err) => {
                eprintln!("Skipped image download ({safe_name}): {err:#}");
            }
        }
    }
}
