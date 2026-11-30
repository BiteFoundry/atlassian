//! Confluence Spaces list (with live filter & multi-site groups) and hierarchical Page Tree rail.

use bitefoundry_html::layout::windowed_single_line_input;
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    config::DensityMode,
    ui::{
        app::{space_group_key, AppState, PaneFocus, SpacePaneRow, UiState},
        chrome::{draw_horizontal_hairline, fill_surface, visible_window},
        doc_view::truncate_width,
        hitmap::{ButtonId, HitTarget},
    },
};

pub(super) fn draw_space_and_tree(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState) {
    let theme = &ui.theme;
    let focused = ui.focus == PaneFocus::Nav;
    let sidebar_style = theme.surface_style(theme.bg_sidebar);
    fill_surface(frame, area, sidebar_style);
    ui.hitmap.add(area, HitTarget::NavPane);
    if area.width < 4 || area.height < 4 {
        return;
    }

    let hdr_rect = Rect::new(area.x, area.y, area.width, 1);
    let focus_mark = if focused { ui.icons.chevron_right } else { " " };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_width(&format!("{focus_mark} Spaces & Pages"), area.width as usize),
            theme.title(focused),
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

    let multi_site = app.is_multi_site_all_mode();
    let extra_group_rows = if multi_site {
        app.config.enabled_sites().len().max(2) as u16
    } else {
        0
    };
    let filter_rows = u16::from(space_filter_shown(ui));
    let space_h = u16::try_from(app.spaces.len())
        .unwrap_or(u16::MAX)
        .saturating_add(1 + filter_rows + extra_group_rows)
        .clamp(3, (inner.height / 2).clamp(7, 12));
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(space_h), Constraint::Min(2)])
        .split(inner);

    draw_spaces_pane(frame, rows[0], app, ui, multi_site);
    draw_page_tree_pane(frame, rows[1], focused, sidebar_style, app, ui);
}

fn draw_page_tree_pane(
    frame: &mut Frame,
    area: Rect,
    focused: bool,
    sidebar_style: Style,
    app: &AppState,
    ui: &mut UiState,
) {
    // Register Page Tree container BEFORE tree item rows.
    ui.hitmap.add(area, HitTarget::WikiNavTree);

    // Expandable Hierarchical Page Tree
    let theme = &ui.theme;
    let tree = app.current_confluence_tree(ui);
    let tree_h = area.height.saturating_sub(1) as usize;
    let mut t_lines = vec![Line::from(Span::styled(
        format!(" PAGE TREE ({}) [Space]", tree.len()),
        theme.muted_style(),
    ))];
    if tree.is_empty() {
        t_lines.push(Line::from(Span::styled(
            "  (no pages — [n] new page)",
            theme.muted_style(),
        )));
    } else if tree_h > 0 {
        let sel = ui
            .confluence_ui
            .selected_tree_row
            .min(tree.len().saturating_sub(1));
        let start = if sel >= tree_h { sel - tree_h + 1 } else { 0 };
        let indent_step = match app.config.density {
            DensityMode::Cozy => "  ",
            DensityMode::Compact => " ",
        };
        for (vis_idx, row) in tree.iter().skip(start).take(tree_h).enumerate() {
            let abs_idx = start + vis_idx;
            let is_sel = abs_idx == sel;
            let style = if focused && ui.confluence_ui.nav_section == 1 && is_sel {
                theme.nav_selection()
            } else if is_sel {
                theme.selection().add_modifier(Modifier::BOLD)
            } else {
                sidebar_style
            };
            let indent = indent_step.repeat(row.depth);
            let branch = if row.expandable {
                if row.expanded {
                    format!("{} ", ui.icons.chevron_down)
                } else {
                    format!("{} ", ui.icons.chevron_right)
                }
            } else if ui.icons.is_ascii() {
                "- ".to_string()
            } else {
                "· ".to_string()
            };
            let text = truncate_width(
                &format!(" {indent}{branch}{}", row.page.title),
                area.width as usize,
            );
            t_lines.push(Line::from(Span::styled(text, style)));
            let row_y = area.y + 1 + vis_idx as u16;
            ui.hitmap
                .add_line(area.x, row_y, area.width, HitTarget::TreeRow(abs_idx));
            if row.expandable {
                let indent_w = indent.width() as u16;
                let chev_x = area.x.saturating_add(indent_w);
                if chev_x < area.right() {
                    let chev_w = 3u16.min(area.right().saturating_sub(chev_x));
                    ui.hitmap
                        .add_line(chev_x, row_y, chev_w, HitTarget::TreeChevron(abs_idx));
                }
            }
        }
    }
    frame.render_widget(Paragraph::new(t_lines).style(sidebar_style), area);
}

/// True when the SPACES pane shows its filter row (typing, or a query is kept).
fn space_filter_shown(ui: &UiState) -> bool {
    ui.confluence_ui.space_filter_active || !ui.confluence_ui.space_filter.text.is_empty()
}

/// SPACES pane: title, optional filter row, and the window of rows that keeps the
/// selected space on screen (grouped under site headers in All Sites mode).
fn draw_spaces_pane(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &mut UiState,
    multi_site: bool,
) {
    // Register Spaces nav section container BEFORE header buttons & item rows.
    ui.hitmap.add(area, HitTarget::WikiNavSpaces);

    let pane_rows = app.space_pane_rows(ui);
    let show_filter = space_filter_shown(ui);
    let selected = ui.confluence_ui.selected_space;
    let sel_row = pane_rows
        .iter()
        .position(|row| *row == SpacePaneRow::Space(selected));
    let list_h = (area.height as usize).saturating_sub(1 + usize::from(show_filter));
    let (mut scroll, mut window) = visible_window(
        sel_row.unwrap_or(ui.confluence_ui.space_scroll),
        ui.confluence_ui.space_scroll,
        list_h,
        pane_rows.len(),
    );
    // Scrolling up onto a group's first space also brings its site header into view.
    if let Some(r) = sel_row.filter(|&r| r == scroll && r > 0 && list_h > 1) {
        if matches!(pane_rows[r - 1], SpacePaneRow::SiteHeader { .. }) {
            scroll = r - 1;
            window = scroll..(scroll + list_h).min(pane_rows.len());
        }
    }
    ui.confluence_ui.space_scroll = scroll;

    let is_space = |row: &SpacePaneRow| matches!(row, SpacePaneRow::Space(_));
    let listed = pane_rows.iter().filter(|row| is_space(row)).count();
    let matched: usize = if multi_site {
        pane_rows
            .iter()
            .map(|row| match row {
                SpacePaneRow::SiteHeader { spaces, .. } => *spaces,
                SpacePaneRow::Space(_) => 0,
            })
            .sum()
    } else {
        listed
    };

    let mut title = " SPACES".to_string();
    if window.start > 0 || window.end < pane_rows.len() {
        let up = if window.start > 0 { "▲" } else { "" };
        let down = if window.end < pane_rows.len() {
            "▼"
        } else {
            ""
        };
        match sel_row {
            Some(r) => {
                let pos = pane_rows[..=r].iter().filter(|row| is_space(row)).count();
                title.push_str(&format!(" {up}{down} {pos}/{listed}"));
            }
            None => title.push_str(&format!(" {up}{down} {listed}")),
        }
    }
    let filter_btn = "[/]";
    let filter_btn_w = filter_btn.width();
    let header_line = if (area.width as usize) > title.width() + filter_btn_w {
        let pad = (area.width as usize).saturating_sub(title.width() + filter_btn_w);
        let btn_x = area.right().saturating_sub(filter_btn_w as u16);
        ui.hitmap.add_line(
            btn_x,
            area.y,
            filter_btn_w as u16,
            HitTarget::Button(ButtonId::FocusLocalFilter),
        );
        Line::from(vec![
            Span::styled(title, ui.theme.muted_style()),
            Span::raw(" ".repeat(pad)),
            Span::styled(filter_btn, ui.theme.accent_style()),
        ])
    } else {
        Line::from(Span::styled(
            truncate_width(&title, area.width as usize),
            ui.theme.muted_style(),
        ))
    };

    let mut lines = vec![header_line];
    if show_filter {
        lines.push(build_space_filter_line(area, matched, app.spaces.len(), ui));
    }

    let sidebar_style = ui.theme.surface_style(ui.theme.bg_sidebar);
    let list_y = area.y + 1 + u16::from(show_filter);
    if app.spaces.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (no spaces)",
            ui.theme.muted_style(),
        )));
    } else if pane_rows.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (no matching spaces)",
            ui.theme.muted_style(),
        )));
    }
    push_space_rows(
        area,
        list_y,
        &pane_rows[window],
        multi_site,
        app,
        ui,
        &mut lines,
    );
    frame.render_widget(Paragraph::new(lines).style(sidebar_style), area);
}

fn build_space_filter_line(
    area: Rect,
    matched: usize,
    total_spaces: usize,
    ui: &mut UiState,
) -> Line<'static> {
    let theme = &ui.theme;
    let filter_y = area.y + 1;
    // Clicking the filter bar focuses the filter instead of falling through to NavPane.
    ui.hitmap.add_line(
        area.x,
        filter_y,
        area.width,
        HitTarget::Button(ButtonId::FocusLocalFilter),
    );
    let prefix = " / ";
    let prefix_w = prefix.width();
    let count_str = format!("  {matched}/{total_spaces}");
    let esc_lbl = "(Esc)";
    let total_w = area.width as usize;
    let active = ui.confluence_ui.space_filter_active;

    let full_suffix_w = count_str.width() + if active { 1 + esc_lbl.width() } else { 0 };
    let (show_count, show_esc, suffix_w) = if total_w >= prefix_w + 4 + full_suffix_w {
        (true, active, full_suffix_w)
    } else if total_w >= prefix_w + 4 + count_str.width() {
        (true, false, count_str.width())
    } else {
        (false, false, 0)
    };
    let viewport_w = total_w.saturating_sub(prefix_w + suffix_w);

    let mut filter_spans = vec![Span::styled(prefix, theme.accent_style())];
    let mut rendered_w = prefix_w;
    if active {
        let win = windowed_single_line_input(
            &ui.confluence_ui.space_filter.text,
            ui.confluence_ui.space_filter.cursor,
            viewport_w,
        );
        if win.clipped_left {
            filter_spans.push(Span::styled("‹", theme.muted_style()));
            rendered_w += 1;
        }
        if !win.before_cursor.is_empty() {
            rendered_w += win.before_cursor.width();
            filter_spans.push(Span::raw(win.before_cursor));
        }
        if viewport_w > 0 {
            filter_spans.push(Span::styled("▏", theme.accent_style()));
            rendered_w += 1;
        }
        if !win.after_cursor.is_empty() {
            rendered_w += win.after_cursor.width();
            filter_spans.push(Span::raw(win.after_cursor));
        }
        if win.clipped_right {
            filter_spans.push(Span::styled("›", theme.muted_style()));
            rendered_w += 1;
        }
    } else {
        let fitted = truncate_width(&ui.confluence_ui.space_filter.text, viewport_w);
        rendered_w += fitted.width();
        filter_spans.push(Span::raw(fitted));
    }

    if show_count {
        rendered_w += count_str.width();
        filter_spans.push(Span::styled(count_str, theme.muted_style()));
    }
    if show_esc {
        let esc_w = esc_lbl.width();
        let esc_x = area.x.saturating_add((rendered_w + 1) as u16);
        if esc_x < area.right() {
            let clipped_w = (esc_w as u16).min(area.right().saturating_sub(esc_x));
            ui.hitmap.add_line(
                esc_x,
                filter_y,
                clipped_w,
                HitTarget::Button(ButtonId::CloseLocalFilter),
            );
        }
        filter_spans.push(Span::styled(" ", theme.muted_style()));
        filter_spans.push(Span::styled(esc_lbl, theme.muted_style()));
    }
    Line::from(filter_spans)
}

fn push_space_rows(
    area: Rect,
    list_y: u16,
    visible_rows: &[SpacePaneRow],
    multi_site: bool,
    app: &AppState,
    ui: &mut UiState,
    lines: &mut Vec<Line<'static>>,
) {
    let focused = ui.focus == PaneFocus::Nav;
    let selected = ui.confluence_ui.selected_space;
    let sidebar_style = ui.theme.surface_style(ui.theme.bg_sidebar);
    for (offset, row) in visible_rows.iter().enumerate() {
        let y = list_y + offset as u16;
        match row {
            SpacePaneRow::SiteHeader {
                site_id,
                spaces,
                collapsed,
            } => {
                let group_idx = ui.site_group_keys.len();
                ui.site_group_keys.push(space_group_key(site_id));
                let chevron = if *collapsed { "▸" } else { "▾" };
                let site_label = app.site_display_label(site_id);
                lines.push(Line::from(Span::styled(
                    truncate_width(
                        &format!(" {chevron} {site_label} ({spaces})"),
                        area.width as usize,
                    ),
                    ui.theme.accent_style().patch(sidebar_style),
                )));
                ui.hitmap
                    .add_line(area.x, y, area.width, HitTarget::SiteGroupHeader(group_idx));
            }
            SpacePaneRow::Space(idx) => {
                let sp = &app.spaces[*idx];
                let is_sel = selected == *idx;
                let style = if focused && ui.confluence_ui.nav_section == 0 && is_sel {
                    ui.theme.nav_selection()
                } else if is_sel {
                    if ui.theme.no_color {
                        Style::default().add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                            .fg(ui.theme.confluence_teal)
                            .add_modifier(Modifier::BOLD)
                    }
                } else {
                    sidebar_style
                };
                let pfx = match (multi_site, is_sel) {
                    (true, true) => "  ▸ ",
                    (true, false) => "    ",
                    (false, true) => "▸ ",
                    (false, false) => "  ",
                };
                let pin = if sp.pinned { "★ " } else { "" };
                lines.push(Line::from(Span::styled(
                    truncate_width(
                        &format!("{pfx}{pin}{} ({})", sp.name, sp.key),
                        area.width as usize,
                    ),
                    style,
                )));
                ui.hitmap
                    .add_line(area.x, y, area.width, HitTarget::SpaceItem(*idx));
            }
        }
    }
}
