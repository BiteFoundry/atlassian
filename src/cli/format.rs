//! Terminal formatting, Kanban board renderer, and interactive confirmation helpers.

use std::{
    io::{self, Write},
    path::Path,
};

use anyhow::{bail, Context, Result};
use bitefoundry_theme::TerminalColorTier;
use bitefoundry_tui_chrome::{print_lines_with_pager, IconSet};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use serde_json::{json, Value};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{
    atlassian::AtlassianClient,
    config::{self, AppConfig},
    img_preview,
    models::{
        AttachmentItem, BoardSummary, IssueDetail, IssueSummary, PageDetail, SprintSummary,
        StatusCategory,
    },
    safe_text::{sanitize_terminal_inline, sanitize_terminal_text},
    ui::{doc_view, theme::Theme},
};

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

fn resolve_print_theme_and_tier(
    cfg: &AppConfig,
    theme_override: Option<&str>,
) -> (Theme, TerminalColorTier) {
    let cfg_dir = config::config_dir();
    let theme = Theme::resolve_theme(
        cfg.theme,
        cfg.theme_name.as_deref(),
        theme_override,
        &cfg_dir,
    );
    let tier = if theme.no_color {
        TerminalColorTier::NoColor
    } else {
        bitefoundry_theme::detect_terminal_tier()
    };
    (theme, tier)
}

fn detect_print_width() -> usize {
    ratatui::crossterm::terminal::size()
        .map(|(w, _)| usize::from(w))
        .unwrap_or(100)
        .clamp(40, 140)
}

/// Renders a Jira issue into styled Ratatui [`Line`]s suitable for `-p` / `--print` ANSI output.
pub(crate) fn render_issue_print_lines(
    detail: &IssueDetail,
    theme: &Theme,
    icons: IconSet,
    width: usize,
) -> Vec<Line<'static>> {
    let s = &detail.summary;
    let sep = if icons.is_ascii() { " | " } else { " · " };
    let rule = if icons.is_ascii() {
        "-".repeat(width.min(72))
    } else {
        "─".repeat(width.min(72))
    };
    let mut lines = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(
            sanitize_terminal_inline(&s.key).into_owned(),
            theme.accent_style().add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        theme.status_lozenge_span(&s.status.name, s.status.category),
        Span::raw("  "),
        Span::styled(
            sanitize_terminal_inline(&s.summary).into_owned(),
            Style::default()
                .fg(theme.fg_primary)
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::from(Span::styled(
        format!(
            "Type: {}{sep}Priority: {}{sep}Assignee: {}{sep}Sprint: {}",
            sanitize_terminal_inline(&s.issue_type.name),
            s.priority
                .as_ref()
                .map(|p| sanitize_terminal_inline(&p.name))
                .unwrap_or(std::borrow::Cow::Borrowed("-")),
            s.assignee
                .as_ref()
                .map(|u| sanitize_terminal_inline(&u.display_name))
                .unwrap_or(std::borrow::Cow::Borrowed("Unassigned")),
            s.sprint_name
                .as_deref()
                .map(sanitize_terminal_inline)
                .unwrap_or(std::borrow::Cow::Borrowed("-")),
        ),
        theme.muted_style(),
    )));
    if !s.labels.is_empty() {
        let labels: Vec<String> = s
            .labels
            .iter()
            .map(|l| sanitize_terminal_inline(l).into_owned())
            .collect();
        lines.push(Line::from(Span::styled(
            format!("Labels: {}", labels.join(", ")),
            theme.muted_style(),
        )));
    }
    if !s.web_url.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("URL: {}", sanitize_terminal_inline(&s.web_url)),
            theme.muted_style(),
        )));
    }

    let blocks = doc_view::blocks_or_markdown(
        &detail.description_blocks,
        (!detail.description_markdown.trim().is_empty())
            .then_some(detail.description_markdown.as_str()),
    );
    if !blocks.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!("{} Description", icons.doc),
            theme.accent_style(),
        )));
        lines.push(Line::from(Span::styled(rule.clone(), theme.subtle_style())));
        let rendered = doc_view::render_blocks(
            &blocks,
            width.min(u16::MAX as usize) as u16,
            theme,
            None,
            false,
        );
        lines.extend(rendered);
    }

    if !detail.subtasks.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!("{} Subtasks ({})", icons.check_on, detail.subtasks.len()),
            theme.accent_style(),
        )));
        for sub in &detail.subtasks {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    sanitize_terminal_inline(&sub.key).into_owned(),
                    theme.accent_style(),
                ),
                Span::raw(" "),
                theme.status_lozenge_span(&sub.status.name, sub.status.category),
                Span::raw(format!(" {}", sanitize_terminal_inline(&sub.summary))),
            ]));
        }
    }

    if !detail.linked_pages.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!(
                "{} Linked Confluence Pages ({})",
                icons.link,
                detail.linked_pages.len()
            ),
            theme.accent_style(),
        )));
        for page in &detail.linked_pages {
            lines.push(Line::from(Span::styled(
                format!(
                    "  [{}] {} ({})",
                    sanitize_terminal_inline(&page.page_id),
                    sanitize_terminal_inline(&page.title),
                    sanitize_terminal_inline(&page.web_url)
                ),
                Style::default().fg(theme.fg_primary),
            )));
        }
    }

    if !detail.attachments.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!(
                "{} Attachments ({})",
                icons.attachment,
                detail.attachments.len()
            ),
            theme.accent_style(),
        )));
        for att in &detail.attachments {
            lines.push(Line::from(Span::styled(
                format!(
                    "  [{}] {} ({}, {}B)",
                    sanitize_terminal_inline(&att.id),
                    sanitize_terminal_inline(&att.filename),
                    sanitize_terminal_inline(&att.mime_type),
                    att.size
                ),
                theme.muted_style(),
            )));
        }
    }

    if !detail.comments.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!("{} Comments ({})", icons.comment, detail.comments.len()),
            theme.accent_style(),
        )));
        lines.push(Line::from(Span::styled(rule, theme.subtle_style())));
        for c in &detail.comments {
            lines.push(Line::from(vec![
                Span::styled(
                    sanitize_terminal_inline(&c.author.display_name).into_owned(),
                    Style::default()
                        .fg(theme.author(&c.author.display_name))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{sep}{}", sanitize_terminal_inline(&c.created_at)),
                    theme.muted_style(),
                ),
            ]));
            for body_line in sanitize_terminal_text(&c.body_markdown).lines() {
                lines.push(Line::from(format!("  {body_line}")));
            }
        }
    }

    lines
}

/// Renders a Confluence page into styled Ratatui [`Line`]s suitable for `-p` / `--print` ANSI output.
pub(crate) fn render_page_print_lines(
    detail: &PageDetail,
    theme: &Theme,
    icons: IconSet,
    width: usize,
) -> Vec<Line<'static>> {
    let s = &detail.summary;
    let sep = if icons.is_ascii() { " | " } else { " · " };
    let rule = if icons.is_ascii() {
        "-".repeat(width.min(72))
    } else {
        "─".repeat(width.min(72))
    };
    let mut lines = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(
            format!("{} ", icons.doc),
            Style::default().fg(theme.confluence_teal),
        ),
        Span::styled(
            sanitize_terminal_inline(&s.title).into_owned(),
            Style::default()
                .fg(theme.fg_primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "  [{}] v{}",
                sanitize_terminal_inline(&s.id),
                s.version_number
            ),
            theme.muted_style(),
        ),
    ]));
    lines.push(Line::from(Span::styled(
        format!(
            "Space: {}{sep}Author: {}{sep}Updated: {}",
            sanitize_terminal_inline(&s.space_key),
            s.author_name
                .as_deref()
                .map(sanitize_terminal_inline)
                .unwrap_or(std::borrow::Cow::Borrowed("-")),
            sanitize_terminal_inline(&s.updated_at),
        ),
        theme.muted_style(),
    )));
    if !detail.ancestors.is_empty() {
        let trail: Vec<String> = detail
            .ancestors
            .iter()
            .map(|a| sanitize_terminal_inline(&a.title).into_owned())
            .collect();
        lines.push(Line::from(Span::styled(
            format!("Path: {}", trail.join(" > ")),
            theme.muted_style(),
        )));
    }
    if !s.web_url.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("URL: {}", sanitize_terminal_inline(&s.web_url)),
            theme.muted_style(),
        )));
    }

    let blocks = doc_view::blocks_or_markdown(
        &detail.blocks,
        (!detail.body_markdown.trim().is_empty()).then_some(detail.body_markdown.as_str()),
    );
    if !blocks.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(rule.clone(), theme.subtle_style())));
        let rendered = doc_view::render_blocks(
            &blocks,
            width.min(u16::MAX as usize) as u16,
            theme,
            None,
            false,
        );
        lines.extend(rendered);
    }

    if !detail.linked_issue_keys.is_empty() {
        let keys: Vec<String> = detail
            .linked_issue_keys
            .iter()
            .map(|k| sanitize_terminal_inline(k).into_owned())
            .collect();
        lines.push(Line::default());
        lines.push(Line::from(vec![
            Span::styled(
                format!("{} Linked Jira Issues: ", icons.link),
                theme.accent_style(),
            ),
            Span::raw(keys.join(", ")),
        ]));
    }

    if !detail.comments.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!("{} Comments ({})", icons.comment, detail.comments.len()),
            theme.accent_style(),
        )));
        lines.push(Line::from(Span::styled(rule, theme.subtle_style())));
        for c in &detail.comments {
            lines.push(Line::from(vec![
                Span::styled(
                    sanitize_terminal_inline(&c.author_name).into_owned(),
                    Style::default()
                        .fg(theme.author(&c.author_name))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{sep}{}", sanitize_terminal_inline(&c.created_at)),
                    theme.muted_style(),
                ),
            ]));
            for body_line in sanitize_terminal_text(&c.body_markdown).lines() {
                lines.push(Line::from(format!("  {body_line}")));
            }
        }
    }

    lines
}

pub(super) fn print_issue_detail_ansi(
    cfg: &AppConfig,
    detail: &IssueDetail,
    detail_stale: bool,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
    use_pager: bool,
) -> Result<()> {
    let (theme, tier) = resolve_print_theme_and_tier(cfg, theme_override);
    let icons = IconSet::resolve(no_nerd_fonts);
    let width = detect_print_width();
    let mut lines = render_issue_print_lines(detail, &theme, icons, width);
    if detail_stale {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "[Note] Cached issue details are from an earlier revision. Fetch online to refresh.",
            theme.muted_style(),
        )));
    }
    print_lines_with_pager(&lines, tier, use_pager)?;
    Ok(())
}

pub(super) fn print_page_detail_ansi(
    cfg: &AppConfig,
    detail: &PageDetail,
    detail_stale: bool,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
    use_pager: bool,
) -> Result<()> {
    let (theme, tier) = resolve_print_theme_and_tier(cfg, theme_override);
    let icons = IconSet::resolve(no_nerd_fonts);
    let width = detect_print_width();
    let mut lines = render_page_print_lines(detail, &theme, icons, width);
    if detail_stale {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "[Note] Cached page body is from an earlier version. Fetch online to refresh.",
            theme.muted_style(),
        )));
    }
    print_lines_with_pager(&lines, tier, use_pager)?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn format_issue_ansi(
    detail: &IssueDetail,
    theme: &Theme,
    icons: IconSet,
    tier: TerminalColorTier,
    width: usize,
) -> String {
    let lines = render_issue_print_lines(detail, theme, icons, width);
    bitefoundry_tui_chrome::lines_to_ansi_string(&lines, tier)
}

#[cfg(test)]
pub(crate) fn format_page_ansi(
    detail: &PageDetail,
    theme: &Theme,
    icons: IconSet,
    tier: TerminalColorTier,
    width: usize,
) -> String {
    let lines = render_page_print_lines(detail, theme, icons, width);
    bitefoundry_tui_chrome::lines_to_ansi_string(&lines, tier)
}

pub(super) fn print_issue_detail(detail: &IssueDetail) {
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

pub(super) fn print_page_detail(detail: &PageDetail) {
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

pub(super) async fn render_attachments_preview(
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

pub(crate) fn format_kanban_board(
    board: &BoardSummary,
    sprint: Option<&SprintSummary>,
    issues: &[IssueSummary],
) -> String {
    let mut columns: Vec<(String, Vec<&IssueSummary>)> = if !board.columns.is_empty() {
        board
            .columns
            .iter()
            .map(|c| (c.name.clone(), Vec::new()))
            .collect()
    } else {
        vec![
            ("TO DO".to_string(), Vec::new()),
            ("IN PROGRESS".to_string(), Vec::new()),
            ("DONE".to_string(), Vec::new()),
        ]
    };

    for issue in issues {
        let idx = if !board.columns.is_empty() {
            board
                .columns
                .iter()
                .position(|c| {
                    c.status_ids.iter().any(|id| id == &issue.status.id)
                        || c.status_names
                            .iter()
                            .any(|n| n.eq_ignore_ascii_case(&issue.status.name))
                })
                .or_else(|| {
                    board
                        .columns
                        .iter()
                        .position(|c| c.category_hint == issue.status.category)
                })
                .unwrap_or(0)
        } else {
            match issue.status.category {
                StatusCategory::Todo => 0,
                StatusCategory::InProgress => 1,
                StatusCategory::Done => 2,
            }
        };
        if let Some((_, list)) = columns.get_mut(idx) {
            list.push(issue);
        }
    }

    let col_width: usize = 28;
    let mut out = String::new();
    let sprint_label = sprint
        .map(|s| {
            format!(
                " · Sprint: {} [{}]",
                sanitize_terminal_inline(&s.name),
                sanitize_terminal_inline(&s.state)
            )
        })
        .unwrap_or_default();
    out.push_str(&format!(
        "Board #{}: {} ({}){sprint_label}\n",
        board.id,
        sanitize_terminal_inline(&board.name),
        sanitize_terminal_inline(&board.board_type)
    ));

    let col_count = columns.len().max(1);
    let top = format!(
        "┌{}┐\n",
        vec!["─".repeat(col_width + 2); col_count].join("┬")
    );
    let mid = format!(
        "├{}┤\n",
        vec!["─".repeat(col_width + 2); col_count].join("┼")
    );
    let bot = format!(
        "└{}┘\n",
        vec!["─".repeat(col_width + 2); col_count].join("┴")
    );

    out.push_str(&top);
    let header_cells: Vec<String> = columns
        .iter()
        .map(|(name, list)| {
            let label = format!("{name} ({})", list.len());
            format!(" {} ", pad_width(&label, col_width))
        })
        .collect();
    out.push_str(&format!("│{}│\n", header_cells.join("│")));
    out.push_str(&mid);

    let max_cards = columns.iter().map(|(_, l)| l.len()).max().unwrap_or(0);
    if max_cards == 0 {
        let empty_cells: Vec<String> = columns
            .iter()
            .enumerate()
            .map(|(i, _)| {
                let txt = if i == 0 { "(no issues)" } else { "" };
                format!(" {} ", pad_width(txt, col_width))
            })
            .collect();
        out.push_str(&format!("│{}│\n", empty_cells.join("│")));
    } else {
        for row in 0..max_cards {
            let line1: Vec<String> = columns
                .iter()
                .map(|(_, list)| {
                    let text = list
                        .get(row)
                        .map(|i| {
                            let assignee = i
                                .assignee
                                .as_ref()
                                .map(|u| u.display_name.as_str())
                                .unwrap_or("-");
                            format!("{} ({assignee})", i.key)
                        })
                        .unwrap_or_default();
                    format!(" {} ", pad_width(&text, col_width))
                })
                .collect();
            let line2: Vec<String> = columns
                .iter()
                .map(|(_, list)| {
                    let text = list.get(row).map(|i| i.summary.clone()).unwrap_or_default();
                    format!(" {} ", pad_width(&text, col_width))
                })
                .collect();
            out.push_str(&format!("│{}│\n", line1.join("│")));
            out.push_str(&format!("│{}│\n", line2.join("│")));
        }
    }
    out.push_str(&bot);
    out
}

fn pad_width(raw: &str, max_width: usize) -> String {
    let clean = sanitize_terminal_inline(raw);
    let mut acc = String::new();
    let mut width = 0;
    for ch in clean.chars() {
        let cw = ch.width().unwrap_or(0);
        if width + cw > max_width {
            if max_width >= 1 {
                while width + 1 > max_width && !acc.is_empty() {
                    if let Some(popped) = acc.pop() {
                        width = width.saturating_sub(popped.width().unwrap_or(0));
                    }
                }
                acc.push('…');
                width += 1;
            }
            break;
        }
        acc.push(ch);
        width += cw;
    }
    if width < max_width {
        acc.push_str(&" ".repeat(max_width - width));
    }
    let _ = acc.width();
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{IssueStatus, IssueType, UserSummary};

    #[test]
    fn kanban_board_sanitizes_ansi_bidi_and_unicode_tags() {
        let board = BoardSummary {
            id: 7,
            name: "\x1b[31mEvil\x1b[0m Board".into(),
            board_type: "scrum".into(),
            project_key: Some("ENG".into()),
            ..Default::default()
        };
        let issue = IssueSummary {
            key: "ENG-1".into(),
            id: "1".into(),
            summary: format!("Fix\x1b]52;c;secret\x07 \u{202E}bug{}\nfake", '\u{E0001}'),
            status: IssueStatus {
                id: "1".into(),
                name: "To Do".into(),
                category: StatusCategory::Todo,
            },
            issue_type: IssueType {
                name: "Task".into(),
                ..Default::default()
            },
            assignee: Some(UserSummary {
                display_name: "Alice\x1b[2J".into(),
                ..Default::default()
            }),
            ..Default::default()
        };

        let rendered = format_kanban_board(&board, None, &[issue]);
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.contains('\u{202E}'));
        assert!(!rendered.contains('\u{E0001}'));
        assert!(rendered.contains("Board #7: Evil Board (scrum)"));
        assert!(rendered.contains("ENG-1 (Alice)"));
        assert!(rendered.contains("Fix bug fake"));
    }
}
