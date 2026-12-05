//! Bottom status bar rendering (toasts, active tasks, focus hints, utility buttons, density toggle).

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    app::{AppState, PaneFocus, UiState},
    chrome::spinner_glyph_for,
    doc_view::truncate_width,
    hitmap::{ButtonId, HitTarget},
    toast::ToastKind,
};

struct StatusBarLayout {
    area: Rect,
    left_budget: usize,
    bar_style: Style,
    muted_style: Style,
}

pub(super) fn draw_status_bar(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState) {
    let theme = &ui.theme;
    let bar_bg = theme.bar_surface_bg();
    let bar_style = theme.surface_style(bar_bg);
    let bg = if theme.no_color { Color::Reset } else { bar_bg };

    let right_meta = format!(" {} ", app.config.density.label());
    let right_w = right_meta.width();
    let total_w = area.width as usize;
    let show_right = total_w > right_w + 16;
    let left_budget = if show_right {
        total_w - right_w
    } else {
        total_w
    };

    let muted_style = if theme.no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().bg(bg).fg(theme.fg_muted)
    };
    let layout = StatusBarLayout {
        area,
        left_budget,
        bar_style,
        muted_style,
    };

    let mut left_spans: Vec<Span<'static>> = Vec::new();
    let left_used_w = if let Some((msg_text, msg_style)) = build_transient_message(app, ui, bg) {
        render_transient_status(&layout, &msg_text, msg_style, app, ui, &mut left_spans)
    } else {
        render_default_status_segments(&layout, app, ui, &mut left_spans)
    };

    let pad = left_budget.saturating_sub(left_used_w);
    if pad > 0 {
        left_spans.push(Span::styled(" ".repeat(pad), bar_style));
    }
    if show_right {
        ui.hitmap.add_line(
            area.x.saturating_add(left_budget as u16),
            area.y,
            right_w as u16,
            HitTarget::Button(ButtonId::ToggleDensity),
        );
        let right_style = if ui.theme.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().bg(bg).fg(ui.theme.fg_secondary)
        };
        left_spans.push(Span::styled(right_meta, right_style));
    }

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(bar_style),
        area,
    );
}

fn build_transient_message(app: &AppState, ui: &UiState, bg: Color) -> Option<(String, Style)> {
    let theme = &ui.theme;
    if let Some(toast) = ui.toasts.current() {
        let fg = if theme.no_color {
            Color::Reset
        } else {
            match toast.kind {
                ToastKind::Info => theme.accent_soft,
                ToastKind::Success => theme.success,
                ToastKind::Error => theme.error,
            }
        };
        Some((
            format!(" {} ", toast.message),
            Style::default().bg(bg).fg(fg).add_modifier(Modifier::BOLD),
        ))
    } else if let Some(task) = ui.tasks.first_running() {
        let style = Style::default().bg(bg).fg(if theme.no_color {
            Color::Reset
        } else {
            theme.accent_soft
        });
        Some((
            format!(" {} {} ", spinner_glyph_for(ui.icons), task.display()),
            style,
        ))
    } else if app.syncing {
        let style = Style::default().bg(bg).fg(if theme.no_color {
            Color::Reset
        } else {
            theme.accent_soft
        });
        let ellipsis = if ui.icons.is_ascii() { "..." } else { "…" };
        Some((
            format!(
                " {} Syncing workspace{ellipsis} ",
                spinner_glyph_for(ui.icons)
            ),
            style,
        ))
    } else {
        None
    }
}

fn render_transient_status(
    layout: &StatusBarLayout,
    msg_text: &str,
    msg_style: Style,
    app: &AppState,
    ui: &mut UiState,
    left_spans: &mut Vec<Span<'static>>,
) -> usize {
    // Keep right-side utility pills visible & clickable even during transient toasts/sync.
    let mut util_groups: Vec<Vec<(String, Option<ButtonId>)>> = Vec::new();
    if !app.nav_history.is_empty() {
        util_groups.push(vec![(
            format!("[Backspace] Back ({})", app.nav_history.len()),
            Some(ButtonId::BackHistory),
        )]);
    }
    util_groups.push(vec![(
        "[Ctrl+P] Palette".to_string(),
        Some(ButtonId::CommandPalette),
    )]);
    util_groups.push(vec![("[?] Help".to_string(), Some(ButtonId::Help))]);
    util_groups.push(vec![("[q] Quit".to_string(), Some(ButtonId::Quit))]);

    let build_util =
        |groups: &[Vec<(String, Option<ButtonId>)>]| -> Vec<(String, Option<ButtonId>)> {
            let mut out = Vec::new();
            for (idx, grp) in groups.iter().enumerate() {
                if idx > 0 {
                    out.push((" · ".to_string(), None));
                }
                out.extend(grp.iter().cloned());
            }
            if !out.is_empty() {
                out.push((" ".to_string(), None));
            }
            out
        };

    let min_msg_w = 16usize;
    let mut chosen_util: Vec<(String, Option<ButtonId>)> = Vec::new();
    // Keep Back/Palette/Help/Quit in priority order as space permits.
    let mut kept_groups = util_groups;
    while !kept_groups.is_empty() {
        let candidate = build_util(&kept_groups);
        let cand_w: usize = candidate.iter().map(|(s, _)| s.width()).sum();
        if layout.left_budget >= cand_w + min_msg_w {
            chosen_util = candidate;
            break;
        }
        kept_groups.pop();
    }
    let util_w: usize = chosen_util.iter().map(|(s, _)| s.width()).sum();
    let msg_budget = layout.left_budget.saturating_sub(util_w);
    let fitted = truncate_width(msg_text, msg_budget);
    let fw = fitted.width();
    left_spans.push(Span::styled(fitted, msg_style));
    let mut left_used_w = fw;

    if !chosen_util.is_empty() {
        let gap = msg_budget.saturating_sub(fw);
        if gap > 0 {
            left_spans.push(Span::styled(" ".repeat(gap), layout.bar_style));
            left_used_w += gap;
        }
        for (seg, btn) in chosen_util {
            let seg_w = seg.width();
            if let Some(btn_id) = btn {
                ui.hitmap.add_line(
                    layout.area.x.saturating_add(left_used_w as u16),
                    layout.area.y,
                    seg_w as u16,
                    HitTarget::Button(btn_id),
                );
            }
            left_used_w += seg_w;
            left_spans.push(Span::styled(seg, layout.muted_style));
        }
    }
    left_used_w
}

fn render_default_status_segments(
    layout: &StatusBarLayout,
    app: &AppState,
    ui: &mut UiState,
    left_spans: &mut Vec<Span<'static>>,
) -> usize {
    let tonal = ui.theme.supports_tonal_surfaces() && !ui.icons.is_ascii();
    let focus_badge = match (ui.focus, tonal) {
        (PaneFocus::Nav, true) => " NAV ",
        (PaneFocus::Main, true) => " MAIN ",
        (PaneFocus::Detail, true) => " DETAIL ",
        (PaneFocus::JqlBar, true) => " JQL ",
        (PaneFocus::SearchBar, true) => " SEARCH ",
        (PaneFocus::Nav, false) => " [NAV] ",
        (PaneFocus::Main, false) => " [MAIN] ",
        (PaneFocus::Detail, false) => " [DETAIL] ",
        (PaneFocus::JqlBar, false) => " [JQL] ",
        (PaneFocus::SearchBar, false) => " [SEARCH] ",
    };
    let sep = if ui.icons.is_ascii() { " | " } else { " · " };
    let mut segments: Vec<(String, Option<ButtonId>)> = vec![(focus_badge.to_string(), None)];
    if tonal {
        segments.push((" ".to_string(), None));
    }
    if ui.zoomed_pane.is_some() {
        segments.push((
            format!("{} ZOOM", ui.icons.zoom),
            Some(ButtonId::ToggleZoom),
        ));
        segments.push((sep.to_string(), None));
        segments.push(("[z] Unzoom".to_string(), Some(ButtonId::ToggleZoom)));
        segments.push((sep.to_string(), None));
    }
    if !app.nav_history.is_empty() {
        segments.push((
            format!("[Backspace] Back ({})", app.nav_history.len()),
            Some(ButtonId::BackHistory),
        ));
        segments.push((sep.to_string(), None));
    }
    if !ui.show_nav_rail {
        segments.push(("Nav Hidden".to_string(), Some(ButtonId::ToggleNavRail)));
        segments.push((sep.to_string(), None));
    } else {
        segments.push(("[Ctrl+B] Nav".to_string(), Some(ButtonId::ToggleNavRail)));
        segments.push((sep.to_string(), None));
    }
    if !ui.hover.capture_enabled {
        segments.push((
            "[Alt+M] Mouse: OFF".to_string(),
            Some(ButtonId::ToggleMouseCapture),
        ));
        segments.push((sep.to_string(), None));
    }
    segments.push((format!("Tab Pane{sep}1-6 Tabs{sep}"), None));
    segments.push((
        "[Ctrl+P] Palette".to_string(),
        Some(ButtonId::CommandPalette),
    ));
    segments.push((sep.to_string(), None));
    segments.push(("[?] Help".to_string(), Some(ButtonId::Help)));
    segments.push((sep.to_string(), None));
    segments.push(("[q] Quit".to_string(), Some(ButtonId::Quit)));
    segments.push((" ".to_string(), None));

    let badge_style = if tonal {
        ui.theme.surface_keycap_style(false)
    } else {
        layout.muted_style
    };
    let mut left_used_w = 0usize;
    for (seg_idx, (seg, btn)) in segments.into_iter().enumerate() {
        let seg_style = if seg_idx == 0 {
            badge_style
        } else {
            layout.muted_style
        };
        let rem = layout.left_budget.saturating_sub(left_used_w);
        if rem == 0 {
            break;
        }
        let seg_w = seg.width();
        if seg_w <= rem {
            if let Some(btn_id) = btn {
                ui.hitmap.add_line(
                    layout.area.x.saturating_add(left_used_w as u16),
                    layout.area.y,
                    seg_w as u16,
                    HitTarget::Button(btn_id),
                );
            }
            left_used_w += seg_w;
            left_spans.push(Span::styled(seg, seg_style));
        } else {
            let fitted = truncate_width(&seg, rem);
            let fw = fitted.width();
            if let Some(btn_id) = btn {
                if fw > 0 {
                    ui.hitmap.add_line(
                        layout.area.x.saturating_add(left_used_w as u16),
                        layout.area.y,
                        fw as u16,
                        HitTarget::Button(btn_id),
                    );
                }
            }
            left_used_w += fw;
            left_spans.push(Span::styled(fitted, seg_style));
            break;
        }
    }
    left_used_w
}
