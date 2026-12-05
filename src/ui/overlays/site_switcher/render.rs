//! Rendering and badge formatting for [`SiteSwitcherOverlay`].

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    app::{AppState, UiState},
    doc_view::truncate_width,
    hitmap::{ButtonId, HitMap, HitTarget},
    overlays::{
        centered_rect, modal_pill_secondary, register_modal_chrome, render_button_bar,
        render_modal_card,
    },
    theme::Theme,
};

use super::{SiteSwitcherEntry, SiteSwitcherOverlay, SiteSwitcherRow};

struct AllSitesSummary {
    enabled_sites: usize,
    total_sites: usize,
    total_issues: usize,
    total_pages: usize,
    is_active: bool,
}

impl SiteSwitcherOverlay {
    pub fn draw(
        &self,
        frame: &mut Frame,
        area: Rect,
        _app: &AppState,
        ui: &UiState,
        hitmap: &mut HitMap,
    ) {
        let theme = &ui.theme;
        let rows = self.visible_rows();
        let desired_h = (rows.len().max(2) as u16 + 6)
            .clamp(10, 22)
            .min(area.height.saturating_sub(2))
            .max(8);
        let desired_w = 82.min(area.width.saturating_sub(4)).max(34);
        let rect = centered_rect(area, desired_w, desired_h);
        bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);

        let inner = render_modal_card(
            frame,
            rect,
            "Switch Site (Ctrl+S)",
            theme,
            ui.icons.is_ascii(),
        );
        register_modal_chrome(rect, frame, theme, hitmap, true);
        if inner.width == 0 || inner.height < 4 {
            return;
        }

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(2),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .split(inner);

        // Filter bar + divider hairline
        let mut query_spans = vec![Span::styled(" > ", theme.accent_style())];
        if self.query.text.is_empty() {
            query_spans.push(Span::styled(
                truncate_width(
                    "Type to filter sites (name, URL, Cloud/DC)…",
                    chunks[0].width.saturating_sub(4) as usize,
                ),
                theme.muted_style(),
            ));
        } else {
            query_spans.push(Span::raw(self.query.text.as_str()));
            query_spans.push(Span::styled("▏", theme.accent_style()));
        }
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(query_spans),
                Line::from(Span::styled(
                    "─".repeat(chunks[0].width as usize),
                    Style::default().fg(theme.border),
                )),
            ]),
            chunks[0],
        );

        let max_rows = chunks[1].height as usize;
        let sel = self.selected.min(rows.len().saturating_sub(1));
        let start = if sel >= max_rows && max_rows > 0 {
            sel - max_rows + 1
        } else {
            0
        };

        let mut lines = Vec::new();
        if rows.is_empty() {
            lines.push(Line::from(Span::styled(
                "  No matching sites",
                theme.muted_style(),
            )));
        } else {
            let row_w = chunks[1].width as usize;
            for (vis_idx, row) in rows.iter().skip(start).take(max_rows).enumerate() {
                let abs_idx = start + vis_idx;
                let is_sel = abs_idx == sel;
                let line = match row {
                    SiteSwitcherRow::AllSites {
                        enabled_sites,
                        total_sites,
                        total_issues,
                        total_pages,
                        is_active,
                    } => render_all_sites_row(
                        &AllSitesSummary {
                            enabled_sites: *enabled_sites,
                            total_sites: *total_sites,
                            total_issues: *total_issues,
                            total_pages: *total_pages,
                            is_active: *is_active,
                        },
                        is_sel,
                        row_w,
                        theme,
                    ),
                    SiteSwitcherRow::Site(entry_idx) => {
                        render_site_row(&self.entries[*entry_idx], is_sel, row_w, theme)
                    }
                };
                lines.push(line);
                let row_y = chunks[1].y + vis_idx as u16;
                hitmap.add_line(
                    chunks[1].x,
                    row_y,
                    chunks[1].width,
                    HitTarget::OverlayItem(abs_idx),
                );
                if matches!(row, SiteSwitcherRow::Site(_)) {
                    let toggle_w = 6u16.min(chunks[1].width);
                    hitmap.add_line(
                        chunks[1].x,
                        row_y,
                        toggle_w,
                        HitTarget::OverlayItemToggle(abs_idx),
                    );
                }
            }
        }
        frame.render_widget(Paragraph::new(lines), chunks[1]);

        render_button_bar(
            frame,
            chunks[2],
            &[
                (
                    "[d] Discover",
                    ButtonId::OverlayDiscoverSites,
                    modal_pill_secondary(theme),
                ),
                (
                    "[r] Sync All",
                    ButtonId::SyncAll,
                    modal_pill_secondary(theme),
                ),
            ],
            Some("· Enter select · Space toggle enabled · Esc close"),
            theme,
            hitmap,
        );
    }
}

/// Normalizes deployment + auth strings into minimal-chrome badge labels
/// (`Cloud OAuth`, `Cloud Token`, `Data Center`).
pub fn normalize_site_badge(deployment_label: &str, auth_label: &str) -> String {
    let dep = deployment_label.trim();
    let auth = auth_label.trim();
    let dep_l = dep.to_ascii_lowercase();
    let auth_l = auth.to_ascii_lowercase();

    if dep_l.contains("data center")
        || dep_l.contains("datacenter")
        || dep_l == "dc"
        || dep_l.contains("server")
        || auth_l.contains("data center")
        || auth_l.contains("datacenter")
    {
        return "Data Center".to_string();
    }
    if auth_l.contains("oauth") {
        return "Cloud OAuth".to_string();
    }
    if auth_l.contains("token") || auth_l.contains("basic") || auth_l.contains("api") {
        return "Cloud Token".to_string();
    }
    if !auth.is_empty() && !dep.is_empty() {
        if auth_l.starts_with(&dep_l) {
            return auth.to_string();
        }
        return format!("{dep} {auth}");
    }
    if !auth.is_empty() {
        auth.to_string()
    } else if !dep.is_empty() {
        dep.to_string()
    } else {
        "Cloud".to_string()
    }
}

/// Renders a minimal-chrome badge span for `Cloud OAuth`, `Cloud Token`, or `Data Center`.
pub fn format_site_badge_span(badge_label: &str, theme: &Theme) -> Span<'static> {
    let text = format!(" {badge_label} ");
    if theme.no_color {
        return Span::styled(
            format!("[{badge_label}]"),
            Style::default().add_modifier(Modifier::BOLD),
        );
    }
    let lower = badge_label.to_ascii_lowercase();
    let style = if lower.contains("oauth") {
        Style::default()
            .bg(theme.chip_bg)
            .fg(theme.chip_fg)
            .add_modifier(Modifier::BOLD)
    } else if lower.contains("data center") || lower.contains("datacenter") {
        Style::default()
            .bg(theme.bg_elevated)
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .bg(theme.wiki_chip_bg)
            .fg(theme.confluence_teal)
            .add_modifier(Modifier::BOLD)
    };
    Span::styled(text, style)
}

fn render_all_sites_row(
    summary: &AllSitesSummary,
    is_sel: bool,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let row_style = if is_sel {
        theme.selection()
    } else {
        Style::default().fg(theme.fg)
    };
    let meta_style = if is_sel {
        theme.selection().remove_modifier(Modifier::BOLD)
    } else {
        theme.muted_style()
    };
    let check_style = if theme.no_color {
        row_style.add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.success)
            .add_modifier(Modifier::BOLD)
            .patch(row_style)
    };

    let cursor = if is_sel { "▸ " } else { "  " };
    let check = if summary.is_active { "✓ " } else { "  " };
    let dot = if summary.enabled_sites > 0 {
        "● "
    } else {
        "○ "
    };
    let dot_style = if summary.enabled_sites > 0 {
        if theme.no_color {
            row_style
        } else {
            Style::default().fg(theme.success).patch(row_style)
        }
    } else {
        meta_style
    };

    let title = "All Sites (Federated)";
    let counts = if summary.total_sites == summary.enabled_sites {
        format!(
            "{} sites · {} issues · {} pages",
            summary.enabled_sites, summary.total_issues, summary.total_pages
        )
    } else {
        format!(
            "{}/{} enabled · {} issues · {} pages",
            summary.enabled_sites, summary.total_sites, summary.total_issues, summary.total_pages
        )
    };

    let prefix_w = cursor.width() + check.width() + dot.width();
    let counts_text = if width > prefix_w + title.width() + 8 {
        truncate_width(&counts, width.saturating_sub(prefix_w + title.width() + 3))
    } else {
        String::new()
    };
    let title_budget = width.saturating_sub(prefix_w + counts_text.width() + 2);
    let title_text = truncate_width(title, title_budget);
    let pad = width.saturating_sub(prefix_w + title_text.width() + counts_text.width() + 1);

    let mut spans = vec![
        Span::styled(cursor, row_style),
        Span::styled(check, check_style),
        Span::styled(dot, dot_style),
        Span::styled(title_text, row_style.add_modifier(Modifier::BOLD)),
        Span::styled(" ".repeat(pad), row_style),
    ];
    if !counts_text.is_empty() {
        spans.push(Span::styled(counts_text, meta_style));
        spans.push(Span::styled(" ", row_style));
    }
    Line::from(spans)
}

fn render_site_row(
    entry: &SiteSwitcherEntry,
    is_sel: bool,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let row_style = if is_sel {
        theme.selection()
    } else if entry.enabled {
        Style::default().fg(theme.fg)
    } else {
        theme.muted_style()
    };
    let meta_style = if is_sel {
        theme.selection().remove_modifier(Modifier::BOLD)
    } else {
        theme.muted_style()
    };
    let check_style = if theme.no_color {
        row_style.add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.success)
            .add_modifier(Modifier::BOLD)
            .patch(row_style)
    };
    let dot_style = if entry.enabled {
        if theme.no_color {
            row_style
        } else {
            Style::default().fg(theme.success).patch(row_style)
        }
    } else {
        meta_style
    };

    let cursor = if is_sel { "▸ " } else { "  " };
    let check = if entry.is_active { "✓ " } else { "  " };
    let dot = if entry.enabled { "● " } else { "○ " };

    let badge_label = entry.badge_label();
    let badge_span = format_site_badge_span(&badge_label, theme);
    let badge_w = badge_span.width();

    let counts = if width >= 72 {
        format!("{}i · {}p", entry.issue_count, entry.page_count)
    } else {
        String::new()
    };
    let counts_w = if counts.is_empty() {
        0
    } else {
        counts.width() + 2
    };

    let prefix_w = cursor.width() + check.width() + dot.width();
    let right_w = badge_w + counts_w + 1;
    let left_budget = width.saturating_sub(prefix_w + right_w + 1);

    let host = entry.display_host();
    let name_and_host = if !host.is_empty() && left_budget > entry.name.width() + 8 {
        let host_budget = left_budget.saturating_sub(entry.name.width() + 2);
        let short_host = truncate_width(host, host_budget);
        (entry.name.clone(), format!("  {short_host}"))
    } else {
        (truncate_width(&entry.name, left_budget), String::new())
    };

    let used_left = prefix_w + name_and_host.0.width() + name_and_host.1.width();
    let pad = width.saturating_sub(used_left + right_w);

    let mut spans = vec![
        Span::styled(cursor, row_style),
        Span::styled(check, check_style),
        Span::styled(dot, dot_style),
        Span::styled(
            name_and_host.0,
            if entry.is_active || is_sel {
                row_style.add_modifier(Modifier::BOLD)
            } else {
                row_style
            },
        ),
    ];
    if !name_and_host.1.is_empty() {
        spans.push(Span::styled(name_and_host.1, meta_style));
    }
    spans.push(Span::styled(" ".repeat(pad.max(1)), row_style));
    spans.push(badge_span);
    if !counts.is_empty() {
        spans.push(Span::styled(format!("  {counts}"), meta_style));
    }
    spans.push(Span::styled(" ", row_style));

    Line::from(spans)
}
