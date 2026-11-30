//! Sync, SQLite cache stats, and interactive settings bar for the Directory tab.

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    models::SiteScope,
    ui::{
        app::{AppState, UiState},
        chrome::{draw_horizontal_hairline, fill_surface, format_site_display, spinner_glyph},
        hitmap::{ButtonId, HitMap, HitTarget},
    },
};

use super::ConnectedSiteRow;

pub(super) fn draw_stats_and_controls(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &mut UiState,
    sites: &[ConnectedSiteRow],
) {
    let theme = &ui.theme;
    let card_style = theme.surface_style(theme.bg_card);
    let content_rect = Rect::new(area.x, area.y, area.width, area.height.saturating_sub(1));
    fill_surface(frame, content_rect, card_style);
    draw_horizontal_hairline(
        frame,
        area.x,
        area.bottom().saturating_sub(1),
        area.width,
        theme.subtle_style(),
    );

    if content_rect.width == 0 || content_rect.height < 4 {
        return;
    }

    let c = &app.cache_counts;
    let (site_label, deploy_label, auth_status) = resolve_site_summary(app, sites);
    let sync_lbl = if app.syncing {
        format!("{} Syncing…", spinner_glyph())
    } else if app.sync_summary.is_empty() {
        "Idle".to_string()
    } else {
        app.sync_summary.clone()
    };
    let update_lbl = match &ui.directory_ui.last_update {
        Some(u) if u.update_available => format!("Update available: {}", u.latest_version),
        Some(u) => format!("Up to date ({})", u.current_version),
        None => format!("v{}", env!("CARGO_PKG_VERSION")),
    };

    // Row 1: clickable Site label opens SiteSwitcher
    let site_prefix = " Site: ";
    let site_x = content_rect.x.saturating_add(site_prefix.width() as u16);
    if site_x < content_rect.right() {
        let site_w = (site_label.width() as u16).min(content_rect.right().saturating_sub(site_x));
        ui.hitmap.add_line(
            site_x,
            content_rect.y + 1,
            site_w,
            HitTarget::Button(ButtonId::SiteSwitcher),
        );
    }

    // Row 3: Status | Version | Theme | Density | Images | Drawer (all 4 settings clickable)
    let status_prefix_1 = " Status: ";
    let status_prefix_2 = "  |  Version: ";
    let status_pipe = "  |  ";
    let theme_pill = format!("Theme: {}", app.config.theme_display_label());
    let density_pill = format!("Density: {}", app.config.density.label());
    let images_pill = format!("Images: {}", if ui.inline_images { "ON" } else { "OFF" });
    let drawer_pill = format!(
        "Drawer: {}",
        if ui.auto_detail_drawer { "ON" } else { "OFF" }
    );
    let status_sep = "  ";
    let pills_start_x = content_rect
        .x
        .saturating_add(status_prefix_1.width() as u16)
        .saturating_add(sync_lbl.width() as u16)
        .saturating_add(status_prefix_2.width() as u16)
        .saturating_add(update_lbl.width() as u16)
        .saturating_add(status_pipe.width() as u16);
    register_status_pill_hits(
        content_rect,
        pills_start_x,
        status_sep.width() as u16,
        &[
            (theme_pill.as_str(), ButtonId::CycleTheme),
            (density_pill.as_str(), ButtonId::ToggleDensity),
            (images_pill.as_str(), ButtonId::ToggleInlineImages),
            (drawer_pill.as_str(), ButtonId::ToggleDrawer),
        ],
        &mut ui.hitmap,
    );

    let sync_btn_text = " [r] Sync All ";
    let update_btn_text = " [U] Check Update ";
    let pin_btn_text = " [p] Toggle Pin ";
    let (sync_btn_style, update_btn_style, pin_btn_style) = stats_button_styles(theme);

    let lines = vec![
        Line::from(Span::styled(
            " Sync · Cache Stats · Settings",
            theme.title(true),
        )),
        Line::from(vec![
            Span::styled(site_prefix, theme.muted_style()),
            Span::styled(site_label, theme.accent_style()),
            Span::styled(format!(" ({deploy_label})  |  Auth: "), theme.muted_style()),
            Span::raw(auth_status),
        ]),
        Line::from(vec![
            Span::styled(" SQLite Cache: ", theme.muted_style()),
            Span::raw(format!(
                "Projects {} · Boards {} · Issues {} · Spaces {} · Pages {}",
                c.projects, c.boards, c.issues, c.spaces, c.pages
            )),
        ]),
        Line::from(vec![
            Span::styled(status_prefix_1, theme.muted_style()),
            Span::raw(sync_lbl),
            Span::styled(status_prefix_2, theme.muted_style()),
            Span::raw(update_lbl),
            Span::styled(status_pipe, theme.muted_style()),
            Span::styled(theme_pill, theme.muted_style()),
            Span::styled(status_sep, theme.muted_style()),
            Span::styled(density_pill, theme.muted_style()),
            Span::styled(status_sep, theme.muted_style()),
            Span::styled(images_pill, sync_btn_style),
            Span::styled(status_sep, theme.muted_style()),
            Span::styled(drawer_pill, update_btn_style),
        ]),
        Line::from(vec![
            Span::styled(sync_btn_text, sync_btn_style),
            Span::raw(" "),
            Span::styled(update_btn_text, update_btn_style),
            Span::raw(" "),
            Span::styled(pin_btn_text, pin_btn_style),
            Span::raw(" "),
            Span::styled(" [h/l] Switch List ", theme.muted_style()),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines).style(card_style), content_rect);

    if content_rect.height >= 5 {
        register_action_button_hits(
            content_rect,
            sync_btn_text,
            update_btn_text,
            pin_btn_text,
            &mut ui.hitmap,
        );
    }
}

fn stats_button_styles(theme: &crate::ui::theme::Theme) -> (Style, Style, Style) {
    if theme.no_color {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        (bold, bold, bold)
    } else {
        (
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
            Style::default()
                .fg(theme.confluence_teal)
                .add_modifier(Modifier::BOLD),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )
    }
}

fn resolve_site_summary(app: &AppState, sites: &[ConnectedSiteRow]) -> (String, String, String) {
    match &app.site_scope {
        SiteScope::Only(site_id) => {
            if let Some(row) = sites
                .iter()
                .find(|s| s.site_id.eq_ignore_ascii_case(site_id))
            {
                let url = row.display_url();
                let lbl = if url.is_empty() || url.eq_ignore_ascii_case(&row.name) {
                    row.name.clone()
                } else {
                    format!("{} · {url}", row.name)
                };
                (lbl, row.deployment_label.clone(), row.auth_label.clone())
            } else if let Some(prof) = app.config.find_effective_site(site_id) {
                (
                    prof.display_name().to_string(),
                    prof.deployment.as_str().to_string(),
                    if app.auth.is_logged_in() {
                        "Authenticated".to_string()
                    } else {
                        "Not signed in".to_string()
                    },
                )
            } else {
                (
                    site_id.clone(),
                    app.config.deployment.as_str().to_string(),
                    if app.auth.is_logged_in() {
                        "Authenticated".to_string()
                    } else {
                        "Not signed in".to_string()
                    },
                )
            }
        }
        SiteScope::All => {
            if sites.len() > 1 {
                let enabled_n = sites.iter().filter(|s| s.enabled).count();
                let signed_in = sites
                    .iter()
                    .filter(|s| {
                        !s.auth_label.eq_ignore_ascii_case("Offline")
                            && !s.auth_label.eq_ignore_ascii_case("Not signed in")
                    })
                    .count();
                (
                    format!("All Sites ({enabled_n} enabled)"),
                    format!("{} configured", sites.len()),
                    format!("{signed_in}/{} authenticated", sites.len()),
                )
            } else if let Some(only) = sites.first() {
                let url = only.display_url();
                let lbl = if url.is_empty() {
                    only.name.clone()
                } else {
                    url.to_string()
                };
                (lbl, only.deployment_label.clone(), only.auth_label.clone())
            } else {
                (
                    format_site_display(&app.config.site_url),
                    app.config.deployment.as_str().to_string(),
                    if app.auth.is_logged_in() {
                        "Authenticated".to_string()
                    } else {
                        "Not signed in".to_string()
                    },
                )
            }
        }
    }
}

fn register_status_pill_hits(
    content_rect: Rect,
    start_x: u16,
    sep_w: u16,
    pills: &[(&str, ButtonId)],
    hitmap: &mut HitMap,
) {
    let status_row_y = content_rect.y + 3;
    let mut cx = start_x;
    for &(label, btn_id) in pills {
        let w = label.width() as u16;
        if cx < content_rect.right() {
            let clipped = w.min(content_rect.right().saturating_sub(cx));
            hitmap.add_line(cx, status_row_y, clipped, HitTarget::Button(btn_id));
        }
        cx = cx.saturating_add(w).saturating_add(sep_w);
    }
}

fn register_action_button_hits(
    content_rect: Rect,
    sync_btn_text: &str,
    update_btn_text: &str,
    pin_btn_text: &str,
    hitmap: &mut HitMap,
) {
    let row = content_rect.y + 4;
    let sync_w = sync_btn_text.width() as u16;
    let update_x = content_rect.x.saturating_add(sync_w + 1);
    let update_w = update_btn_text.width() as u16;
    let pin_x = update_x.saturating_add(update_w + 1);
    let pin_w = pin_btn_text.width() as u16;
    if content_rect.x < content_rect.right() {
        let clipped = sync_w.min(content_rect.right().saturating_sub(content_rect.x));
        hitmap.add_line(
            content_rect.x,
            row,
            clipped,
            HitTarget::Button(ButtonId::SyncAll),
        );
    }
    if update_x < content_rect.right() {
        let clipped = update_w.min(content_rect.right().saturating_sub(update_x));
        hitmap.add_line(
            update_x,
            row,
            clipped,
            HitTarget::Button(ButtonId::CheckUpdate),
        );
    }
    if pin_x < content_rect.right() {
        let clipped = pin_w.min(content_rect.right().saturating_sub(pin_x));
        hitmap.add_line(pin_x, row, clipped, HitTarget::Button(ButtonId::TogglePin));
    }
}
