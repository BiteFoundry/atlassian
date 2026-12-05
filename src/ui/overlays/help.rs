//! Help overlay (`?`) layout, scroll bounds, and rendering backed by `ATLASSIAN_ACTIONS`.

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap},
    Frame,
};

use crate::ui::{
    app::UiState,
    doc_view::truncate_width,
    hitmap::{HitMap, HitTarget, ScrollbarId},
    overlays::{centered_rect, register_modal_chrome, render_modal_card},
    theme::Theme,
};

fn help_sections_from_registry() -> Vec<(&'static str, Vec<(String, &'static str)>)> {
    crate::ui::action::ATLASSIAN_ACTIONS
        .help_groups()
        .into_iter()
        .map(|(group, actions)| {
            let entries = actions
                .into_iter()
                .filter(|a| !a.keys.is_empty())
                .map(|a| (a.keys.join(" "), a.label))
                .collect::<Vec<_>>();
            (group, entries)
        })
        .filter(|(_, entries)| !entries.is_empty())
        .collect()
}

fn help_modal_rect(area: Rect) -> (Rect, bool) {
    let wide = area.width >= 92;
    let rect = centered_rect(
        area,
        if wide {
            area.width.saturating_sub(4).min(102)
        } else {
            area.width.saturating_sub(4).clamp(32, 76)
        },
        area.height
            .saturating_sub(2)
            .min(if wide { 22 } else { 28 })
            .max(12),
    );
    (rect, wide)
}

fn build_help_section_lines(
    idx: usize,
    title: &str,
    entries: &[(String, &'static str)],
    bracketed: bool,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let mut lines = Vec::with_capacity(entries.len() + 1);
    let header = if bracketed {
        format!(" [{title}]")
    } else {
        format!(" {title}")
    };
    lines.push(Line::from(Span::styled(
        header,
        Style::default()
            .fg(section_color(idx, theme))
            .add_modifier(Modifier::BOLD),
    )));
    for (k, desc) in entries {
        lines.push(Line::from(vec![
            Span::styled(format!("  {k:<18}"), theme.accent_style()),
            Span::raw((*desc).to_string()),
        ]));
    }
    lines
}

/// Builds all formatted `?` Help overlay lines from [`crate::ui::action::ATLASSIAN_ACTIONS`].
pub fn build_help_lines(theme: &Theme) -> Vec<Line<'static>> {
    let sections = help_sections_from_registry();
    let mut lines = Vec::new();
    for (idx, (title, entries)) in sections.iter().enumerate() {
        if idx > 0 {
            lines.push(Line::from(""));
        }
        lines.extend(build_help_section_lines(idx, title, entries, true, theme));
    }
    lines
}

/// Computes the maximum vertical scroll offset for `Overlay::Help` at the given terminal area.
pub fn help_max_scroll_for(area: Rect) -> u16 {
    let (rect, wide) = help_modal_rect(area);
    let inner_h = rect.height.saturating_sub(2);
    let body_h = inner_h.saturating_sub(1) as usize;
    if body_h == 0 {
        return 0;
    }
    let sections = help_sections_from_registry();
    let total_lines = if wide {
        let mut left = 0usize;
        let mut right = 0usize;
        let mut left_count = 0usize;
        let mut right_count = 0usize;
        for (idx, (_, entries)) in sections.iter().enumerate() {
            if idx % 2 == 0 {
                if left_count > 0 {
                    left += 1;
                }
                left += entries.len() + 1;
                left_count += 1;
            } else {
                if right_count > 0 {
                    right += 1;
                }
                right += entries.len() + 1;
                right_count += 1;
            }
        }
        left.max(right)
    } else {
        sections
            .iter()
            .enumerate()
            .map(|(i, (_, entries))| entries.len() + 1 + usize::from(i > 0))
            .sum()
    };
    total_lines.saturating_sub(body_h) as u16
}

pub fn draw_help_overlay(frame: &mut Frame, area: Rect, ui: &mut UiState, hitmap: &mut HitMap) {
    let max_scroll = help_max_scroll_for(area);
    ui.help_max_scroll = max_scroll;
    let theme = &ui.theme;
    let (rect, wide) = help_modal_rect(area);
    bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);

    let inner = render_modal_card(
        frame,
        rect,
        "Atlassian TUI Keyboard Shortcuts (?)",
        theme,
        ui.icons.is_ascii(),
    );
    register_modal_chrome(rect, frame, theme, hitmap, true);
    if inner.width == 0 || inner.height < 3 {
        return;
    }

    let body_area = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(1),
    );
    let footer_area = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
    hitmap.add(body_area, HitTarget::OverlayScrollArea);

    let scroll = ui.help_scroll.min(max_scroll);
    let show_scrollbar = max_scroll > 0 && body_area.width > 2;
    let content_area = if show_scrollbar {
        Rect::new(
            body_area.x,
            body_area.y,
            body_area.width.saturating_sub(1),
            body_area.height,
        )
    } else {
        body_area
    };

    let sections = help_sections_from_registry();
    if wide {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(content_area);

        let mut left_lines = Vec::new();
        let mut right_lines = Vec::new();
        for (idx, (title, entries)) in sections.iter().enumerate() {
            if idx % 2 == 0 {
                if !left_lines.is_empty() {
                    left_lines.push(Line::from(""));
                }
                left_lines.extend(build_help_section_lines(idx, title, entries, false, theme));
            } else {
                if !right_lines.is_empty() {
                    right_lines.push(Line::from(""));
                }
                right_lines.extend(build_help_section_lines(idx, title, entries, false, theme));
            }
        }

        if cols[0].width > 0 {
            frame.render_widget(
                Paragraph::new(left_lines)
                    .wrap(Wrap { trim: false })
                    .scroll((scroll, 0)),
                cols[0],
            );
        }
        if cols[1].width > 0 {
            frame.render_widget(
                Paragraph::new(right_lines)
                    .wrap(Wrap { trim: false })
                    .scroll((scroll, 0)),
                cols[1],
            );
        }
    } else {
        let mut lines = Vec::new();
        for (idx, (title, entries)) in sections.iter().enumerate() {
            if idx > 0 {
                lines.push(Line::from(""));
            }
            lines.extend(build_help_section_lines(idx, title, entries, true, theme));
        }
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .scroll((scroll, 0)),
            content_area,
        );
    }

    if show_scrollbar {
        let sb_area = Rect::new(
            body_area.right().saturating_sub(1),
            body_area.y,
            1,
            body_area.height,
        );
        let mut sb_state =
            ScrollbarState::new(max_scroll.saturating_add(1) as usize).position(scroll as usize);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .thumb_style(Style::default().fg(theme.accent))
            .track_style(theme.muted_style());
        frame.render_stateful_widget(scrollbar, sb_area, &mut sb_state);
        let viewport_len = usize::from(body_area.height);
        let content_len = viewport_len.saturating_add(usize::from(max_scroll));
        let geom = bitefoundry_tui_mouse::ScrollbarGeom::new(
            sb_area,
            content_len,
            viewport_len,
            usize::from(scroll),
        );
        hitmap.add(
            sb_area,
            HitTarget::Scrollbar {
                id: ScrollbarId::HelpModal,
                geom,
            },
        );
    }

    let hint = if max_scroll > 0 {
        " Wheel/↑↓ scroll · Enter / Esc / ? close help"
    } else {
        " Enter / Esc / ? close help"
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_width(hint, footer_area.width as usize),
            Style::default().fg(theme.muted).add_modifier(Modifier::DIM),
        )),
        footer_area,
    );
}

fn section_color(idx: usize, theme: &Theme) -> ratatui::style::Color {
    match idx {
        0 => theme.confluence_teal,
        1 => theme.accent,
        2 => theme.success,
        _ => theme.warning,
    }
}
