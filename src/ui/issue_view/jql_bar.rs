//! JQL query and local issue filter input bar for the Issues tab.

use bitefoundry_html::layout::windowed_single_line_input;
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    app::{AppState, PaneFocus, UiState},
    chrome::{draw_horizontal_hairline, fill_surface},
    doc_view::truncate_width,
    hitmap::{ButtonId, HitTarget},
};

pub(super) fn draw_jql_bar(frame: &mut Frame, area: Rect, _app: &AppState, ui: &mut UiState) {
    let theme = &ui.theme;
    let jql_focused = ui.focus == PaneFocus::JqlBar;
    let filter_focused = ui.issue_ui.local_filter_active;
    let active = jql_focused || filter_focused;

    let bar_surface = theme.surface_style(if active {
        theme.bg_elevated
    } else {
        theme.bg_header
    });
    let input_rect = Rect::new(area.x, area.y, area.width, 1);
    fill_surface(frame, input_rect, bar_surface);
    ui.hitmap.add(area, HitTarget::JqlBar);

    let line = if filter_focused {
        build_local_filter_line(input_rect, bar_surface, ui)
    } else {
        build_jql_input_line(input_rect, bar_surface, jql_focused, ui)
    };
    frame.render_widget(Paragraph::new(line).style(bar_surface), input_rect);

    if area.height >= 2 {
        draw_horizontal_hairline(
            frame,
            area.x,
            area.y + 1,
            area.width,
            if active {
                ui.theme.accent_style()
            } else {
                ui.theme.subtle_style()
            },
        );
    }
}

fn build_local_filter_line(
    input_rect: Rect,
    bar_surface: Style,
    ui: &mut UiState,
) -> Line<'static> {
    let theme = &ui.theme;
    let muted = theme.muted_style().patch(bar_surface);
    let accent = theme.accent_style().patch(bar_surface);
    let total_w = input_rect.width as usize;

    let prefix = " Filter / ";
    let prefix_w = prefix.width();
    let close_lbl = "(Esc to close)";
    let close_w = close_lbl.width();
    let gap_w = 2usize;
    let show_hint = total_w >= prefix_w + 6 + gap_w + close_w;
    let reserved_right = if show_hint { gap_w + close_w } else { 0 };
    let viewport_w = total_w.saturating_sub(prefix_w + reserved_right);

    let win = windowed_single_line_input(
        &ui.issue_ui.local_filter.text,
        ui.issue_ui.local_filter.cursor,
        viewport_w,
    );
    let mut spans = vec![Span::styled(prefix, accent)];
    let mut rendered_w = 0usize;
    if win.clipped_left {
        spans.push(Span::styled("‹", muted));
        rendered_w += 1;
    }
    if !win.before_cursor.is_empty() {
        rendered_w += win.before_cursor.width();
        spans.push(Span::styled(win.before_cursor, bar_surface));
    }
    if viewport_w > 0 {
        spans.push(Span::styled("▏", accent));
        rendered_w += 1;
    }
    if !win.after_cursor.is_empty() {
        rendered_w += win.after_cursor.width();
        spans.push(Span::styled(win.after_cursor, bar_surface));
    }
    if win.clipped_right {
        spans.push(Span::styled("›", muted));
        rendered_w += 1;
    }
    if show_hint {
        let pad = total_w.saturating_sub(prefix_w + rendered_w + close_w);
        if pad > 0 {
            spans.push(Span::styled(" ".repeat(pad), bar_surface));
        }
        let close_x = input_rect.right().saturating_sub(close_w as u16);
        ui.hitmap.add_line(
            close_x,
            input_rect.y,
            close_w as u16,
            HitTarget::Button(ButtonId::CloseLocalFilter),
        );
        spans.push(Span::styled(close_lbl, muted));
    }
    Line::from(spans)
}

fn build_jql_input_line(
    input_rect: Rect,
    bar_surface: Style,
    jql_focused: bool,
    ui: &mut UiState,
) -> Line<'static> {
    let theme = &ui.theme;
    let muted = theme.muted_style().patch(bar_surface);
    let accent = theme.accent_style().patch(bar_surface);
    let total_w = input_rect.width as usize;

    let prefix = " JQL> ";
    let prefix_w = prefix.width();
    if input_rect.x.saturating_add(prefix_w as u16) <= input_rect.right() {
        ui.hitmap.add_line(
            input_rect.x,
            input_rect.y,
            prefix_w as u16,
            HitTarget::Button(ButtonId::FocusJql),
        );
    }

    let filter_badge = (!ui.issue_ui.local_filter.text.trim().is_empty())
        .then(|| format!("[Filter: {}]", ui.issue_ui.local_filter.text));
    let filter_st = if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        bar_surface.fg(theme.warning)
    };

    let mut right_segments: Vec<(String, Style, Option<ButtonId>)> = Vec::new();
    if jql_focused {
        right_segments.push(("[Enter] Run".to_string(), muted, Some(ButtonId::RunJql)));
    } else {
        right_segments.push(("[J] Edit".to_string(), muted, Some(ButtonId::FocusJql)));
        right_segments.push((" · ".to_string(), muted, None));
        right_segments.push(("[Enter] Run".to_string(), muted, Some(ButtonId::RunJql)));
        right_segments.push((" · ".to_string(), muted, None));
        right_segments.push((
            "[/] Filter".to_string(),
            muted,
            Some(ButtonId::FocusLocalFilter),
        ));
    }
    if let Some(badge) = filter_badge {
        right_segments.push(("  ".to_string(), muted, None));
        right_segments.push((badge, filter_st, Some(ButtonId::FocusLocalFilter)));
    }

    let min_viewport = if jql_focused { 10usize } else { 8usize };
    let gap_w = 2usize;
    let full_right_w: usize = right_segments.iter().map(|(s, _, _)| s.width()).sum();
    let active_right: Vec<(String, Style, Option<ButtonId>)> =
        if total_w >= prefix_w + min_viewport + gap_w + full_right_w {
            right_segments
        } else if jql_focused {
            let short = ("[Enter] Run".to_string(), muted, Some(ButtonId::RunJql));
            if total_w >= prefix_w + min_viewport + gap_w + short.0.width() {
                vec![short]
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
    let active_right_w: usize = active_right.iter().map(|(s, _, _)| s.width()).sum();
    let reserved_right = if active_right.is_empty() {
        0
    } else {
        gap_w + active_right_w
    };
    let viewport_w = total_w.saturating_sub(prefix_w + reserved_right);

    let mut spans = vec![Span::styled(prefix, accent)];
    let mut rendered_w = 0usize;
    if jql_focused {
        let win =
            windowed_single_line_input(&ui.issue_ui.jql.text, ui.issue_ui.jql.cursor, viewport_w);
        if win.clipped_left {
            spans.push(Span::styled("‹", muted));
            rendered_w += 1;
        }
        if !win.before_cursor.is_empty() {
            rendered_w += win.before_cursor.width();
            spans.push(Span::styled(win.before_cursor, bar_surface));
        }
        if viewport_w > 0 {
            spans.push(Span::styled("▏", accent));
            rendered_w += 1;
        }
        if !win.after_cursor.is_empty() {
            rendered_w += win.after_cursor.width();
            spans.push(Span::styled(win.after_cursor, bar_surface));
        }
        if win.clipped_right {
            spans.push(Span::styled("›", muted));
            rendered_w += 1;
        }
    } else {
        let fitted = truncate_width(&ui.issue_ui.jql.text, viewport_w);
        rendered_w += fitted.width();
        spans.push(Span::styled(fitted, bar_surface));
    }

    if !active_right.is_empty() {
        let pad = total_w.saturating_sub(prefix_w + rendered_w + active_right_w);
        if pad > 0 {
            spans.push(Span::styled(" ".repeat(pad), bar_surface));
        }
        let mut cx = input_rect.right().saturating_sub(active_right_w as u16);
        for (seg, st, btn) in active_right {
            let seg_w = seg.width() as u16;
            if let Some(btn_id) = btn {
                if cx < input_rect.right() {
                    let clipped_w = seg_w.min(input_rect.right().saturating_sub(cx));
                    ui.hitmap
                        .add_line(cx, input_rect.y, clipped_w, HitTarget::Button(btn_id));
                }
            }
            spans.push(Span::styled(seg, st));
            cx = cx.saturating_add(seg_w);
        }
    }
    Line::from(spans)
}
