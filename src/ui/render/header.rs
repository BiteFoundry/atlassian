//! Persona header bar with active site pill, workspace tabs, zoom badge, and sync status.

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::{
    app::{AppState, UiState, WorkspaceTab},
    chrome::spinner_glyph_for,
    doc_view::truncate_width,
    hitmap::{ButtonId, HitTarget},
};

const WORKSPACE_TAB_LABELS: [&str; 6] = [
    "1:Board",
    "2:Issues",
    "3:My Work",
    "4:Wiki",
    "5:Search",
    "6:Directory",
];

pub(super) fn draw_persona_header(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState) {
    let theme = &ui.theme;
    let bar_bg = theme.bar_surface_bg();
    let bar_style = theme.surface_style(bar_bg);
    let mut spans = Vec::new();
    let mut x = area.x;

    let badge = theme.persona_badge(app.persona);
    x += badge.content.width() as u16;
    spans.push(badge);

    // Clickable active site pill (opens SiteSwitcherOverlay on click or Ctrl+S).
    spans.push(Span::styled(" ", bar_style));
    x += 1;
    let site_pill_label = truncate_width(&app.header_site_pill_label(), 22);
    let site_pill_text = format!(" {site_pill_label} {} ", ui.icons.chevron_down);
    let site_pill_w = site_pill_text.width() as u16;
    let site_pill_style = if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .bg(theme.chip_bg)
            .fg(theme.chip_fg)
            .add_modifier(Modifier::BOLD)
    };
    if x + site_pill_w <= area.x + area.width {
        ui.hitmap.add_line(
            x,
            area.y,
            site_pill_w,
            HitTarget::Button(ButtonId::SiteSwitcher),
        );
    }
    x += site_pill_w;
    spans.push(Span::styled(site_pill_text, site_pill_style));
    spans.push(Span::styled(" ", bar_style));
    x += 1;

    for (idx, label) in WORKSPACE_TAB_LABELS.iter().enumerate() {
        let active = ui.active_tab.index() == idx;
        let text = format!(" {label} ");
        let w = text.width() as u16;
        let style = if active {
            if theme.no_color {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                let (active_bg, active_fg) = if idx == WorkspaceTab::Confluence.index() {
                    (theme.confluence_teal, theme.confluence_pill_fg)
                } else {
                    (theme.jira_cobalt, theme.jira_pill_fg)
                };
                Style::default()
                    .bg(active_bg)
                    .fg(active_fg)
                    .add_modifier(Modifier::BOLD)
            }
        } else if theme.no_color {
            Style::default()
        } else {
            Style::default().bg(bar_bg).fg(theme.fg_secondary)
        };
        if x + w <= area.x + area.width {
            ui.hitmap.add_line(x, area.y, w, HitTarget::Tab(idx));
        }
        x += w;
        spans.push(Span::styled(text, style));
    }

    if ui.zoomed_pane.is_some() {
        spans.push(Span::styled(" ", bar_style));
        x += 1;
        let zoom_text = format!(" {} ZOOM ", ui.icons.zoom);
        let zoom_w = zoom_text.width() as u16;
        let zoom_style = if theme.no_color {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default()
                .bg(theme.warning)
                .fg(theme.bg_canvas)
                .add_modifier(Modifier::BOLD)
        };
        if x + zoom_w <= area.x + area.width {
            ui.hitmap
                .add_line(x, area.y, zoom_w, HitTarget::Button(ButtonId::ToggleZoom));
        }
        x += zoom_w;
        spans.push(Span::styled(zoom_text, zoom_style));
    }

    push_header_right_status(area, x, bar_style, app, ui, &mut spans);

    frame.render_widget(Paragraph::new(Line::from(spans)).style(bar_style), area);
}

fn push_header_right_status(
    area: Rect,
    x: u16,
    bar_style: Style,
    app: &AppState,
    ui: &mut UiState,
    spans: &mut Vec<Span<'static>>,
) {
    let theme = &ui.theme;
    // Right side: user & sync status with Braille/ASCII spinner when active
    let user_str = app
        .me
        .as_ref()
        .map(|u| format!("@{}", u.display_name))
        .unwrap_or_else(|| {
            if app.auth.is_logged_in() {
                "Authenticated".to_string()
            } else {
                "Offline".to_string()
            }
        });
    let is_busy = app.syncing || ui.tasks.first_running().is_some();
    let sync_status = if is_busy {
        format!("{} Syncing", spinner_glyph_for(ui.icons))
    } else if app.auth.is_logged_in() {
        format!("{} Connected", ui.icons.active_dot)
    } else if ui.icons.is_ascii() {
        "o Offline".to_string()
    } else {
        "○ Offline".to_string()
    };
    let dot_sep = if ui.icons.is_ascii() { "|" } else { "·" };
    let right_text = format!(" {user_str} {dot_sep} {sync_status} ");
    let right_w = right_text.width() as u16;
    let remaining = (area.x + area.width).saturating_sub(x);
    if remaining > right_w {
        let pad_w = remaining - right_w;
        spans.push(Span::styled(" ".repeat(pad_w as usize), bar_style));
        let status_x = x.saturating_add(pad_w);
        ui.hitmap.add_line(
            status_x,
            area.y,
            right_w,
            HitTarget::Button(ButtonId::SyncAll),
        );
        let status_fg = if theme.no_color {
            Color::Reset
        } else if is_busy {
            theme.accent_soft
        } else if app.auth.is_logged_in() {
            theme.success
        } else {
            theme.fg_muted
        };
        spans.push(Span::styled(
            right_text,
            if theme.no_color {
                Style::default()
            } else {
                Style::default().bg(theme.bar_surface_bg()).fg(status_fg)
            },
        ));
    } else if remaining > 0 {
        spans.push(Span::styled(" ".repeat(remaining as usize), bar_style));
    }
}
