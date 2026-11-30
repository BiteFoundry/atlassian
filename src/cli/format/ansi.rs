//! Styled ANSI / pager renderers for Jira issues and Confluence pages.

use anyhow::Result;
use bitefoundry_theme::TerminalColorTier;
use bitefoundry_tui_chrome::{print_lines_with_pager, IconSet};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::{
    config::{self, AppConfig},
    models::{IssueDetail, PageDetail},
    safe_text::{sanitize_terminal_inline, sanitize_terminal_text},
    ui::{doc_view, theme::Theme},
};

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

pub(in crate::cli) fn print_issue_detail_ansi(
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

pub(in crate::cli) fn print_page_detail_ansi(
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
