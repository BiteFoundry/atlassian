//! Saved Filters and density-aware Issues navigation rail for the Issues tab.

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use crate::{
    config::DensityMode,
    models::IssueSummary,
    ui::{
        app::{AppState, PaneFocus, UiState},
        chrome::{draw_horizontal_hairline, fill_surface, visible_window},
        doc_view::truncate_width,
        hitmap::HitTarget,
    },
};

enum IssueNavRow {
    SiteHeader {
        site_id: String,
        count: usize,
        collapsed: bool,
    },
    Issue(usize),
}

struct IssueRowRenderSpec<'a> {
    area: Rect,
    row_lines: usize,
    focused: bool,
    sidebar_style: Style,
    indented: bool,
    sel: usize,
    issue: &'a IssueSummary,
}

pub(super) fn draw_issue_nav(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState) {
    let theme = &ui.theme;
    let focused = ui.focus == PaneFocus::Nav;
    let sidebar_style = theme.surface_style(theme.bg_sidebar);
    fill_surface(frame, area, sidebar_style);
    ui.hitmap.add(area, HitTarget::NavPane);
    if area.width < 4 || area.height < 4 {
        return;
    }

    let hdr_rect = Rect::new(area.x, area.y, area.width, 1);
    let focus_mark = if focused { "▸" } else { " " };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_width(
                &format!("{focus_mark} Filters & Issues"),
                area.width as usize,
            ),
            if focused {
                theme.accent_style().patch(sidebar_style)
            } else {
                theme
                    .muted_style()
                    .patch(sidebar_style)
                    .add_modifier(Modifier::BOLD)
            },
        )))
        .style(sidebar_style),
        hdr_rect,
    );
    draw_horizontal_hairline(
        frame,
        area.x,
        area.y + 1,
        area.width,
        if focused {
            theme.accent_style()
        } else {
            theme.subtle_style()
        },
    );

    let inner = Rect::new(
        area.x,
        area.y + 2,
        area.width,
        area.height.saturating_sub(2),
    );
    if inner.height < 4 {
        return;
    }

    let filter_h = (app.saved_filters.len() as u16 + 1).clamp(3, 7);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(filter_h), Constraint::Min(2)])
        .split(inner);

    // Register nav section containers BEFORE item rows for hover-scroll & fallback clicks.
    ui.hitmap.add(rows[0], HitTarget::IssueNavFilters);
    ui.hitmap.add(rows[1], HitTarget::IssueNavIssues);

    draw_saved_filters(frame, rows[0], focused, sidebar_style, app, ui);
    draw_issues_list(frame, rows[1], focused, sidebar_style, app, ui);
}

fn draw_saved_filters(
    frame: &mut Frame,
    area: Rect,
    focused: bool,
    sidebar_style: Style,
    app: &AppState,
    ui: &mut UiState,
) {
    let filter_list_h = area.height.saturating_sub(1) as usize;
    let (f_scroll, f_window) = visible_window(
        ui.issue_ui.selected_filter,
        ui.issue_ui.filter_scroll,
        filter_list_h,
        app.saved_filters.len(),
    );
    ui.issue_ui.filter_scroll = f_scroll;
    let mut filter_title = " SAVED FILTERS".to_string();
    if f_window.start > 0 || f_window.end < app.saved_filters.len() {
        let up = if f_window.start > 0 { "▲" } else { "" };
        let down = if f_window.end < app.saved_filters.len() {
            "▼"
        } else {
            ""
        };
        filter_title.push_str(&format!(" {up}{down}"));
    }
    let mut f_lines = vec![Line::from(Span::styled(
        truncate_width(&filter_title, area.width as usize),
        ui.theme.muted_style(),
    ))];
    for (offset, idx) in f_window.enumerate() {
        let f = &app.saved_filters[idx];
        let is_sel = ui.issue_ui.selected_filter == idx;
        let is_active_focus = focused && ui.issue_ui.nav_section == 0 && is_sel;
        let style = if is_active_focus {
            ui.theme.nav_selection()
        } else if is_sel {
            ui.theme.accent_style()
        } else {
            sidebar_style
        };
        let pfx = if is_sel { "▸ " } else { "  " };
        let star = if f.builtin { "" } else { "★ " };
        f_lines.push(Line::from(Span::styled(
            truncate_width(&format!("{pfx}{star}{}", f.name), area.width as usize),
            style,
        )));
        ui.hitmap.add_line(
            area.x,
            area.y + 1 + offset as u16,
            area.width,
            HitTarget::FilterItem(idx),
        );
    }
    frame.render_widget(Paragraph::new(f_lines).style(sidebar_style), area);
}

fn draw_issues_list(
    frame: &mut Frame,
    area: Rect,
    focused: bool,
    sidebar_style: Style,
    app: &AppState,
    ui: &mut UiState,
) {
    // Issue list (density-aware: Cozy = 2 lines per issue, Compact = 1 line per issue)
    // In multi-site All Sites mode, renders collapsible site group headers with viewport scroll.
    let issues_with_sites = app.filtered_issues_with_sites(ui);
    let list_h = area.height.saturating_sub(1) as usize;
    let i_lines = if issues_with_sites.is_empty() {
        ui.issue_ui.issue_scroll = 0;
        vec![
            Line::from(Span::styled(" ISSUES (0)", ui.theme.muted_style())),
            Line::from(Span::styled(
                "  No issues to display",
                ui.theme.muted_style(),
            )),
        ]
    } else if list_h > 0 && app.is_multi_site_all_mode() {
        render_multi_site_issues(area, focused, sidebar_style, &issues_with_sites, app, ui)
    } else if list_h > 0 {
        let issues: Vec<_> = issues_with_sites.into_iter().map(|(_, i)| i).collect();
        render_single_site_issues(area, focused, sidebar_style, &issues, app, ui)
    } else {
        vec![Line::from(Span::styled(
            format!(" ISSUES ({})", issues_with_sites.len()),
            ui.theme.muted_style(),
        ))]
    };
    frame.render_widget(Paragraph::new(i_lines).style(sidebar_style), area);
}

fn build_multi_site_issue_rows(
    issues_with_sites: &[(String, IssueSummary)],
    app: &AppState,
    ui: &UiState,
) -> Vec<IssueNavRow> {
    let mut site_order: Vec<String> = Vec::new();
    for site in app.config.enabled_sites() {
        if !site_order.iter().any(|s| s.eq_ignore_ascii_case(&site.id)) {
            site_order.push(site.id);
        }
    }
    for (sid, _) in issues_with_sites {
        if !site_order.iter().any(|s| s.eq_ignore_ascii_case(sid)) {
            site_order.push(sid.clone());
        }
    }

    let mut nav_rows = Vec::new();
    for site_id in site_order {
        let group_indices: Vec<usize> = issues_with_sites
            .iter()
            .enumerate()
            .filter(|(_, (sid, _))| sid.eq_ignore_ascii_case(&site_id))
            .map(|(i, _)| i)
            .collect();
        if group_indices.is_empty() {
            continue;
        }
        let collapse_key = format!("issues:{site_id}");
        let collapsed = ui.collapsed_site_groups.contains(&collapse_key);
        nav_rows.push(IssueNavRow::SiteHeader {
            site_id,
            count: group_indices.len(),
            collapsed,
        });
        if !collapsed {
            for abs_idx in group_indices {
                nav_rows.push(IssueNavRow::Issue(abs_idx));
            }
        }
    }
    nav_rows
}

fn render_multi_site_issues(
    area: Rect,
    focused: bool,
    sidebar_style: Style,
    issues_with_sites: &[(String, IssueSummary)],
    app: &AppState,
    ui: &mut UiState,
) -> Vec<Line<'static>> {
    let list_h = area.height.saturating_sub(1) as usize;
    let row_lines = match app.config.density {
        DensityMode::Cozy => 2usize,
        DensityMode::Compact => 1usize,
    };
    let sel = ui
        .issue_ui
        .selected_issue
        .min(issues_with_sites.len().saturating_sub(1));
    let w = area.width as usize;

    let nav_rows = build_multi_site_issue_rows(issues_with_sites, app, ui);
    let row_height = |r: &IssueNavRow| -> usize {
        match r {
            IssueNavRow::SiteHeader { .. } => 1,
            IssueNavRow::Issue(_) => row_lines,
        }
    };
    let sel_row = nav_rows
        .iter()
        .position(|r| matches!(r, IssueNavRow::Issue(i) if *i == sel));

    let mut scroll = ui
        .issue_ui
        .issue_scroll
        .min(nav_rows.len().saturating_sub(1));
    if let Some(sr) = sel_row {
        if sr < scroll {
            scroll = sr;
        } else {
            while scroll < sr {
                let used: usize = nav_rows[scroll..=sr].iter().map(row_height).sum();
                if used <= list_h {
                    break;
                }
                scroll += 1;
            }
        }
        if sr == scroll
            && scroll > 0
            && matches!(nav_rows[scroll - 1], IssueNavRow::SiteHeader { .. })
            && row_lines < list_h
        {
            scroll -= 1;
        }
    }
    while scroll > 0 {
        let used: usize = nav_rows[(scroll - 1)..].iter().map(row_height).sum();
        if used <= list_h {
            scroll -= 1;
        } else {
            break;
        }
    }
    ui.issue_ui.issue_scroll = scroll;

    let total_from_scroll: usize = nav_rows[scroll..].iter().map(row_height).sum();
    let mut issues_title = format!(" ISSUES ({})", issues_with_sites.len());
    if scroll > 0 || total_from_scroll > list_h {
        let up = if scroll > 0 { "▲" } else { "" };
        let down = if total_from_scroll > list_h {
            "▼"
        } else {
            ""
        };
        issues_title.push_str(&format!(" {up}{down}"));
    }
    let mut i_lines = vec![Line::from(Span::styled(
        truncate_width(&issues_title, w),
        ui.theme.muted_style(),
    ))];

    let max_y = area.bottom();
    let mut cursor_y = area.y + 1;
    for row in &nav_rows[scroll..] {
        if cursor_y >= max_y {
            break;
        }
        match row {
            IssueNavRow::SiteHeader {
                site_id,
                count,
                collapsed,
            } => {
                let collapse_key = format!("issues:{site_id}");
                let group_idx = ui.site_group_keys.len();
                ui.site_group_keys.push(collapse_key);
                let chevron = if *collapsed { "▸" } else { "▾" };
                let site_label = app.site_display_label(site_id);
                i_lines.push(Line::from(Span::styled(
                    truncate_width(&format!(" {chevron} {site_label} ({count})"), w),
                    ui.theme.accent_style().patch(sidebar_style),
                )));
                ui.hitmap.add_line(
                    area.x,
                    cursor_y,
                    area.width,
                    HitTarget::SiteGroupHeader(group_idx),
                );
                cursor_y += 1;
            }
            IssueNavRow::Issue(abs_idx) => {
                let spec = IssueRowRenderSpec {
                    area,
                    row_lines,
                    focused,
                    sidebar_style,
                    indented: true,
                    sel,
                    issue: &issues_with_sites[*abs_idx].1,
                };
                cursor_y = push_issue_row_lines(&spec, *abs_idx, cursor_y, ui, &mut i_lines);
            }
        }
    }
    i_lines
}

fn render_single_site_issues(
    area: Rect,
    focused: bool,
    sidebar_style: Style,
    issues: &[IssueSummary],
    app: &AppState,
    ui: &mut UiState,
) -> Vec<Line<'static>> {
    let list_h = area.height.saturating_sub(1) as usize;
    let row_lines = match app.config.density {
        DensityMode::Cozy => 2usize,
        DensityMode::Compact => 1usize,
    };
    let visible_items = (list_h / row_lines).max(1);
    let sel = ui
        .issue_ui
        .selected_issue
        .min(issues.len().saturating_sub(1));
    let (scroll, window) =
        visible_window(sel, ui.issue_ui.issue_scroll, visible_items, issues.len());
    ui.issue_ui.issue_scroll = scroll;

    let mut issues_title = format!(" ISSUES ({})", issues.len());
    if window.start > 0 || window.end < issues.len() {
        let up = if window.start > 0 { "▲" } else { "" };
        let down = if window.end < issues.len() { "▼" } else { "" };
        issues_title.push_str(&format!(" {up}{down}"));
    }
    let mut i_lines = vec![Line::from(Span::styled(
        truncate_width(&issues_title, area.width as usize),
        ui.theme.muted_style(),
    ))];

    let mut cursor_y = area.y + 1;
    for abs_idx in window {
        let spec = IssueRowRenderSpec {
            area,
            row_lines,
            focused,
            sidebar_style,
            indented: false,
            sel,
            issue: &issues[abs_idx],
        };
        cursor_y = push_issue_row_lines(&spec, abs_idx, cursor_y, ui, &mut i_lines);
    }
    i_lines
}

fn push_issue_row_lines(
    spec: &IssueRowRenderSpec<'_>,
    abs_idx: usize,
    cursor_y: u16,
    ui: &mut UiState,
    i_lines: &mut Vec<Line<'static>>,
) -> u16 {
    let theme = &ui.theme;
    let issue = spec.issue;
    let is_sel = abs_idx == spec.sel;
    let (icon, icon_color) = theme.issue_type_badge(&issue.issue_type);
    let row_style = if is_sel && spec.focused && ui.issue_ui.nav_section == 1 {
        theme.nav_selection()
    } else if is_sel {
        theme.selection().add_modifier(Modifier::BOLD)
    } else {
        spec.sidebar_style
    };
    let (sel_pfx, unsel_pfx, sum_pad, key_extra) = if spec.indented {
        ("  ▸ ", "    ", "      ", 8usize)
    } else {
        ("▸ ", "  ", "    ", 6usize)
    };
    let w = spec.area.width as usize;

    if spec.row_lines == 2 && cursor_y + 1 < spec.area.bottom() {
        let status_txt = truncate_width(
            &issue.status.name,
            w.saturating_sub(issue.key.len() + key_extra),
        );
        i_lines.push(Line::from(vec![
            Span::styled(if is_sel { sel_pfx } else { unsel_pfx }, row_style),
            Span::styled(format!("{icon} "), Style::default().fg(icon_color)),
            Span::styled(
                format!("{} ", issue.key),
                theme.accent_style().patch(row_style),
            ),
            Span::styled(status_txt, theme.muted_style().patch(row_style)),
        ]));
        let summary_line = truncate_width(&format!("{sum_pad}{}", issue.summary), w);
        i_lines.push(Line::from(Span::styled(summary_line, row_style)));
        ui.hitmap.add_line(
            spec.area.x,
            cursor_y,
            spec.area.width,
            HitTarget::IssueRow(abs_idx),
        );
        ui.hitmap.add_line(
            spec.area.x,
            cursor_y + 1,
            spec.area.width,
            HitTarget::IssueRow(abs_idx),
        );
        cursor_y + 2
    } else {
        let title_budget = w.saturating_sub(issue.key.len() + key_extra);
        let summary = truncate_width(&issue.summary, title_budget);
        i_lines.push(Line::from(vec![
            Span::styled(if is_sel { sel_pfx } else { unsel_pfx }, row_style),
            Span::styled(format!("{icon} "), Style::default().fg(icon_color)),
            Span::styled(
                format!("{} ", issue.key),
                theme.accent_style().patch(row_style),
            ),
            Span::styled(summary, row_style),
        ]));
        ui.hitmap.add_line(
            spec.area.x,
            cursor_y,
            spec.area.width,
            HitTarget::IssueRow(abs_idx),
        );
        cursor_y + 1
    }
}
