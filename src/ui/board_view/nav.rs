//! Board & Sprint navigation rail for the Kanban Board tab.

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use crate::ui::{
    app::{AppState, PaneFocus, UiState},
    chrome::{draw_horizontal_hairline, fill_surface, visible_window},
    doc_view::truncate_width,
    hitmap::HitTarget,
};

enum BoardNavRow {
    SiteHeader {
        site_id: String,
        count: usize,
        collapsed: bool,
    },
    Board(usize),
}

pub(super) fn draw_board_nav(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState) {
    let theme = &ui.theme;
    let focused = ui.focus == PaneFocus::Nav;
    let sidebar_style = theme.surface_style(theme.bg_sidebar);
    fill_surface(frame, area, sidebar_style);
    ui.hitmap.add(area, HitTarget::NavPane);
    if area.width < 4 || area.height < 4 {
        return;
    }

    draw_nav_header(frame, area, focused, sidebar_style, ui);

    let inner = Rect::new(
        area.x,
        area.y + 2,
        area.width,
        area.height.saturating_sub(2),
    );
    if inner.height < 3 {
        return;
    }

    let multi_site = app.is_multi_site_all_mode();
    let extra_group_rows = if multi_site {
        app.config.enabled_sites().len().max(2) as u16
    } else {
        0
    };
    let split_h =
        (app.boards.len() as u16 + 2 + extra_group_rows).clamp(3, (inner.height / 2).max(3));
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(split_h), Constraint::Min(2)])
        .split(inner);

    // Register nav section containers BEFORE item rows for hover-scroll & click fallback.
    ui.hitmap.add(rows[0], HitTarget::BoardNavBoards);
    ui.hitmap.add(rows[1], HitTarget::BoardNavSprints);

    draw_boards_section(frame, rows[0], focused, sidebar_style, app, ui);
    draw_sprints_section(frame, rows[1], focused, sidebar_style, app, ui);
}

fn draw_nav_header(
    frame: &mut Frame,
    area: Rect,
    focused: bool,
    sidebar_style: Style,
    ui: &UiState,
) {
    let theme = &ui.theme;
    // 1-line minimal-chrome section header
    let header_area = Rect::new(area.x, area.y, area.width, 1);
    let header_style = if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .bg(theme.bg_sidebar)
            .fg(if focused {
                theme.accent
            } else {
                theme.fg_secondary
            })
            .add_modifier(Modifier::BOLD)
    };
    let focus_mark = if focused { "▸" } else { " " };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_width(
                &format!("{focus_mark} Boards & Sprints"),
                area.width as usize,
            ),
            header_style,
        )))
        .style(sidebar_style),
        header_area,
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
}

fn draw_boards_section(
    frame: &mut Frame,
    area: Rect,
    focused: bool,
    sidebar_style: Style,
    app: &AppState,
    ui: &mut UiState,
) {
    let b_lines = if app.boards.is_empty() {
        ui.board_ui.board_scroll = 0;
        vec![
            Line::from(Span::styled(" AGILE BOARDS", ui.theme.muted_style())),
            Line::from(Span::styled("  (no boards)", ui.theme.muted_style())),
        ]
    } else if app.is_multi_site_all_mode() {
        render_multi_site_boards(area, focused, sidebar_style, app, ui)
    } else {
        render_single_site_boards(area, focused, sidebar_style, app, ui)
    };
    frame.render_widget(Paragraph::new(b_lines).style(sidebar_style), area);
}

fn build_multi_site_board_rows(app: &AppState, ui: &UiState) -> Vec<BoardNavRow> {
    let mut site_order: Vec<String> = Vec::new();
    for site in app.config.enabled_sites() {
        if !site_order.iter().any(|s| s.eq_ignore_ascii_case(&site.id)) {
            site_order.push(site.id);
        }
    }
    for sid in &app.board_site_ids {
        if !site_order.iter().any(|s| s.eq_ignore_ascii_case(sid)) {
            site_order.push(sid.clone());
        }
    }

    let mut nav_rows = Vec::new();
    for site_id in site_order {
        let group_indices: Vec<usize> = app
            .boards
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                app.board_site_ids
                    .get(*i)
                    .map(|s| s.eq_ignore_ascii_case(&site_id))
                    .unwrap_or(false)
            })
            .map(|(i, _)| i)
            .collect();
        if group_indices.is_empty() {
            continue;
        }
        let collapse_key = format!("board:{site_id}");
        let collapsed = ui.collapsed_site_groups.contains(&collapse_key);
        nav_rows.push(BoardNavRow::SiteHeader {
            site_id,
            count: group_indices.len(),
            collapsed,
        });
        if !collapsed {
            for idx in group_indices {
                nav_rows.push(BoardNavRow::Board(idx));
            }
        }
    }
    nav_rows
}

fn render_multi_site_boards(
    area: Rect,
    focused: bool,
    sidebar_style: Style,
    app: &AppState,
    ui: &mut UiState,
) -> Vec<Line<'static>> {
    let board_list_h = area.height.saturating_sub(1) as usize;
    let nav_rows = build_multi_site_board_rows(app, ui);

    let sel_row = nav_rows
        .iter()
        .position(|r| matches!(r, BoardNavRow::Board(i) if *i == ui.board_ui.selected_board));
    let (mut scroll, mut window) = visible_window(
        sel_row.unwrap_or(ui.board_ui.board_scroll),
        ui.board_ui.board_scroll,
        board_list_h,
        nav_rows.len(),
    );
    if let Some(r) = sel_row.filter(|&r| r == scroll && r > 0 && board_list_h > 1) {
        if matches!(nav_rows[r - 1], BoardNavRow::SiteHeader { .. }) {
            scroll = r - 1;
            window = scroll..(scroll + board_list_h).min(nav_rows.len());
        }
    }
    ui.board_ui.board_scroll = scroll;

    let mut b_lines = vec![section_title_line(
        " AGILE BOARDS",
        &window,
        nav_rows.len(),
        area.width as usize,
        ui.theme.muted_style(),
    )];

    for (offset, row) in nav_rows[window].iter().enumerate() {
        let y = area.y + 1 + offset as u16;
        match row {
            BoardNavRow::SiteHeader {
                site_id,
                count,
                collapsed,
            } => {
                let collapse_key = format!("board:{site_id}");
                let group_idx = ui.site_group_keys.len();
                ui.site_group_keys.push(collapse_key);
                let chevron = if *collapsed { "▸" } else { "▾" };
                let site_label = app.site_display_label(site_id);
                b_lines.push(Line::from(Span::styled(
                    truncate_width(
                        &format!(" {chevron} {site_label} ({count})"),
                        area.width as usize,
                    ),
                    ui.theme.accent_style().patch(sidebar_style),
                )));
                ui.hitmap
                    .add_line(area.x, y, area.width, HitTarget::SiteGroupHeader(group_idx));
            }
            BoardNavRow::Board(idx) => {
                let b = &app.boards[*idx];
                let is_sel = ui.board_ui.selected_board == *idx;
                let style = if focused && ui.board_ui.nav_section == 0 && is_sel {
                    ui.theme.nav_selection()
                } else if is_sel {
                    ui.theme.accent_style()
                } else {
                    sidebar_style
                };
                let pfx = if is_sel { "  ▸ " } else { "    " };
                let tag = if b.board_type.eq_ignore_ascii_case("scrum") {
                    "S"
                } else {
                    "K"
                };
                b_lines.push(Line::from(Span::styled(
                    truncate_width(&format!("{pfx}[{tag}] {}", b.name), area.width as usize),
                    style,
                )));
                ui.hitmap
                    .add_line(area.x, y, area.width, HitTarget::BoardItem(*idx));
            }
        }
    }
    b_lines
}

fn render_single_site_boards(
    area: Rect,
    focused: bool,
    sidebar_style: Style,
    app: &AppState,
    ui: &mut UiState,
) -> Vec<Line<'static>> {
    let board_list_h = area.height.saturating_sub(1) as usize;
    let (scroll, window) = visible_window(
        ui.board_ui.selected_board,
        ui.board_ui.board_scroll,
        board_list_h,
        app.boards.len(),
    );
    ui.board_ui.board_scroll = scroll;

    let mut b_lines = vec![section_title_line(
        " AGILE BOARDS",
        &window,
        app.boards.len(),
        area.width as usize,
        ui.theme.muted_style(),
    )];

    for (offset, idx) in window.enumerate() {
        let b = &app.boards[idx];
        let is_sel = ui.board_ui.selected_board == idx;
        let style = if focused && ui.board_ui.nav_section == 0 && is_sel {
            ui.theme.nav_selection()
        } else if is_sel {
            ui.theme.accent_style()
        } else {
            sidebar_style
        };
        let pfx = if is_sel { "▸ " } else { "  " };
        let tag = if b.board_type.eq_ignore_ascii_case("scrum") {
            "S"
        } else {
            "K"
        };
        b_lines.push(Line::from(Span::styled(
            truncate_width(&format!("{pfx}[{tag}] {}", b.name), area.width as usize),
            style,
        )));
        ui.hitmap.add_line(
            area.x,
            area.y + 1 + offset as u16,
            area.width,
            HitTarget::BoardItem(idx),
        );
    }
    b_lines
}

fn draw_sprints_section(
    frame: &mut Frame,
    area: Rect,
    focused: bool,
    sidebar_style: Style,
    app: &AppState,
    ui: &mut UiState,
) {
    let sprint_list_h = area.height.saturating_sub(1) as usize;
    let mut s_lines = Vec::new();
    if app.sprints.is_empty() {
        s_lines.push(Line::from(Span::styled(" SPRINTS", ui.theme.muted_style())));
        s_lines.push(Line::from(Span::styled(
            "  (all board issues)",
            ui.theme.muted_style(),
        )));
        ui.board_ui.sprint_scroll = 0;
    } else {
        let (scroll, window) = visible_window(
            ui.board_ui.selected_sprint,
            ui.board_ui.sprint_scroll,
            sprint_list_h,
            app.sprints.len(),
        );
        ui.board_ui.sprint_scroll = scroll;

        s_lines.push(section_title_line(
            " SPRINTS",
            &window,
            app.sprints.len(),
            area.width as usize,
            ui.theme.muted_style(),
        ));

        for (offset, idx) in window.enumerate() {
            let sp = &app.sprints[idx];
            let is_sel = ui.board_ui.selected_sprint == idx;
            let style = if focused && ui.board_ui.nav_section == 1 && is_sel {
                ui.theme.nav_selection()
            } else if is_sel {
                ui.theme.accent_style()
            } else {
                sidebar_style
            };
            let pfx = if is_sel { "▸ " } else { "  " };
            let state_tag = match sp.state.as_str() {
                "active" => "●",
                "future" => "○",
                _ => "·",
            };
            s_lines.push(Line::from(Span::styled(
                truncate_width(
                    &format!("{pfx}{state_tag} {}", sp.name),
                    area.width as usize,
                ),
                style,
            )));
            ui.hitmap.add_line(
                area.x,
                area.y + 1 + offset as u16,
                area.width,
                HitTarget::SprintItem(idx),
            );
        }
    }
    frame.render_widget(Paragraph::new(s_lines).style(sidebar_style), area);
}

fn section_title_line(
    label: &str,
    window: &std::ops::Range<usize>,
    total: usize,
    width: usize,
    style: Style,
) -> Line<'static> {
    let mut title = label.to_string();
    if window.start > 0 || window.end < total {
        let up = if window.start > 0 { "▲" } else { "" };
        let down = if window.end < total { "▼" } else { "" };
        title.push_str(&format!(" {up}{down}"));
    }
    Line::from(Span::styled(truncate_width(&title, width), style))
}
