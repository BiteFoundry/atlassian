//! Jira Projects and Confluence Spaces directory lists.

use ratatui::{
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use crate::{
    config::DensityMode,
    ui::{
        app::{AppState, UiState},
        chrome::draw_horizontal_hairline,
        doc_view::truncate_width,
        hitmap::HitTarget,
    },
};

pub(super) fn draw_projects(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState) {
    let theme = &ui.theme;
    let active = ui.directory_ui.section == 0;
    ui.hitmap.add(area, HitTarget::DirectoryProjectsPane);
    if area.width < 6 || area.height < 3 {
        return;
    }

    let hdr_rect = Rect::new(area.x, area.y, area.width, 1);
    let mark = if active { "▸" } else { " " };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_width(
                &format!("{mark} Jira Projects ({})", app.projects.len()),
                area.width as usize,
            ),
            theme.title(active),
        ))),
        hdr_rect,
    );
    draw_horizontal_hairline(
        frame,
        area.x,
        area.y + 1,
        area.width,
        if active {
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
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    if app.projects.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled("  (no projects)", theme.muted_style())),
            inner,
        );
        return;
    }

    let row_lines = match app.config.density {
        DensityMode::Cozy => 2usize,
        DensityMode::Compact => 1usize,
    };
    let max_items = ((inner.height as usize) / row_lines).max(1);
    let sel = ui
        .directory_ui
        .selected_project
        .min(app.projects.len().saturating_sub(1));
    let start = if sel >= max_items {
        sel - max_items + 1
    } else {
        0
    };

    let mut lines = Vec::new();
    let mut cursor_y = inner.y;
    for (vis_idx, proj) in app.projects.iter().skip(start).take(max_items).enumerate() {
        let abs_idx = start + vis_idx;
        let is_sel = abs_idx == sel;
        let style = if active && is_sel {
            theme.nav_selection()
        } else if is_sel {
            theme.selection()
        } else {
            Style::default()
        };
        let pin = if proj.pinned { "★ " } else { "  " };
        let w = inner.width as usize;

        if row_lines == 2 && cursor_y + 1 < inner.bottom() {
            lines.push(Line::from(Span::styled(
                truncate_width(
                    &format!(
                        "{}{pin}[{}] {}",
                        if is_sel { "▸ " } else { "  " },
                        proj.key,
                        proj.name
                    ),
                    w,
                ),
                style,
            )));
            lines.push(Line::from(Span::styled(
                truncate_width(&format!("      Type: {}", proj.project_type), w),
                theme.muted_style().patch(style),
            )));
            ui.hitmap.add_line(
                inner.x,
                cursor_y,
                inner.width,
                HitTarget::DirectoryProject(abs_idx),
            );
            ui.hitmap.add_line(
                inner.x,
                cursor_y + 1,
                inner.width,
                HitTarget::DirectoryProject(abs_idx),
            );
            cursor_y += 2;
        } else {
            lines.push(Line::from(Span::styled(
                truncate_width(
                    &format!(
                        "{}{pin}[{}] {} ({})",
                        if is_sel { "▸ " } else { "  " },
                        proj.key,
                        proj.name,
                        proj.project_type
                    ),
                    w,
                ),
                style,
            )));
            ui.hitmap.add_line(
                inner.x,
                cursor_y,
                inner.width,
                HitTarget::DirectoryProject(abs_idx),
            );
            cursor_y += 1;
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

pub(super) fn draw_spaces(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState) {
    let theme = &ui.theme;
    let active = ui.directory_ui.section == 1;
    ui.hitmap.add(area, HitTarget::DirectorySpacesPane);
    if area.width < 6 || area.height < 3 {
        return;
    }

    let hdr_rect = Rect::new(area.x, area.y, area.width, 1);
    let mark = if active { "▸" } else { " " };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_width(
                &format!("{mark} Confluence Spaces ({})", app.spaces.len()),
                area.width as usize,
            ),
            theme.title(active),
        ))),
        hdr_rect,
    );
    draw_horizontal_hairline(
        frame,
        area.x,
        area.y + 1,
        area.width,
        if active {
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
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    if app.spaces.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled("  (no spaces)", theme.muted_style())),
            inner,
        );
        return;
    }

    let row_lines = match app.config.density {
        DensityMode::Cozy => 2usize,
        DensityMode::Compact => 1usize,
    };
    let max_items = ((inner.height as usize) / row_lines).max(1);
    let sel = ui
        .directory_ui
        .selected_space
        .min(app.spaces.len().saturating_sub(1));
    let start = if sel >= max_items {
        sel - max_items + 1
    } else {
        0
    };

    let mut lines = Vec::new();
    let mut cursor_y = inner.y;
    for (vis_idx, sp) in app.spaces.iter().skip(start).take(max_items).enumerate() {
        let abs_idx = start + vis_idx;
        let is_sel = abs_idx == sel;
        let style = if active && is_sel {
            theme.nav_selection()
        } else if is_sel {
            theme.selection()
        } else {
            Style::default()
        };
        let pin = if sp.pinned { "★ " } else { "  " };
        let w = inner.width as usize;

        if row_lines == 2 && cursor_y + 1 < inner.bottom() {
            lines.push(Line::from(Span::styled(
                truncate_width(
                    &format!(
                        "{}{pin}[{}] {}",
                        if is_sel { "▸ " } else { "  " },
                        sp.key,
                        sp.name
                    ),
                    w,
                ),
                style,
            )));
            lines.push(Line::from(Span::styled(
                truncate_width(&format!("      Type: {}", sp.space_type), w),
                theme.muted_style().patch(style),
            )));
            ui.hitmap.add_line(
                inner.x,
                cursor_y,
                inner.width,
                HitTarget::DirectorySpace(abs_idx),
            );
            ui.hitmap.add_line(
                inner.x,
                cursor_y + 1,
                inner.width,
                HitTarget::DirectorySpace(abs_idx),
            );
            cursor_y += 2;
        } else {
            lines.push(Line::from(Span::styled(
                truncate_width(
                    &format!(
                        "{}{pin}[{}] {} ({})",
                        if is_sel { "▸ " } else { "  " },
                        sp.key,
                        sp.name,
                        sp.space_type
                    ),
                    w,
                ),
                style,
            )));
            ui.hitmap.add_line(
                inner.x,
                cursor_y,
                inner.width,
                HitTarget::DirectorySpace(abs_idx),
            );
            cursor_y += 1;
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}
