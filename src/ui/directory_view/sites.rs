//! Connected Sites & Accounts table and row model for the Directory tab.

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    auth::StoredCredentials,
    config::DeploymentKind,
    ui::{
        app::{AppState, UiState},
        chrome::{draw_horizontal_hairline, spinner_glyph, visible_window},
        doc_view::truncate_width,
        hitmap::{ButtonId, HitTarget},
        my_work_view::format_scope_badge,
    },
};

/// Table row rendered in the Directory view's **Connected Sites & Accounts** section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedSiteRow {
    pub site_id: String,
    pub name: String,
    pub site_url: String,
    pub deployment_label: String,
    pub auth_label: String,
    pub enabled: bool,
    pub is_active: bool,
    pub sync_status: String,
}

impl ConnectedSiteRow {
    pub fn display_url(&self) -> &str {
        self.site_url
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/')
    }
}

/// Builds a fallback single-site row from legacy `AppState` config + auth when multi-site rows
/// are not explicitly passed via [`super::draw_with_sites`].
pub fn default_connected_sites(app: &AppState) -> Vec<ConnectedSiteRow> {
    let raw_url = app.config.site_url.trim();
    if raw_url.is_empty() {
        return Vec::new();
    }
    let host = raw_url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    let name = host
        .split('.')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(host)
        .to_string();
    let deployment_label = match app.config.deployment {
        DeploymentKind::Cloud => "Cloud".to_string(),
        DeploymentKind::DataCenter => "Data Center".to_string(),
    };
    let creds = app.auth.load_credentials().ok().flatten();
    let auth_label = match creds {
        Some(StoredCredentials::ApiToken { deployment, .. }) => match deployment {
            DeploymentKind::Cloud => "Cloud Token".to_string(),
            DeploymentKind::DataCenter => "DC Basic".to_string(),
        },
        Some(StoredCredentials::BearerPat { deployment, .. }) => match deployment {
            DeploymentKind::Cloud => "Cloud Bearer".to_string(),
            DeploymentKind::DataCenter => "DC PAT".to_string(),
        },
        Some(StoredCredentials::CloudOAuth { .. }) => "Cloud OAuth".to_string(),
        Some(StoredCredentials::CloudAccountToken { .. }) => "Cloud Token".to_string(),
        None => "Not signed in".to_string(),
    };
    let sync_status = if app.syncing {
        format!("{} Syncing…", spinner_glyph())
    } else if !app.sync_summary.trim().is_empty() {
        app.sync_summary.clone()
    } else if creds.is_some() {
        "Idle".to_string()
    } else {
        "Offline".to_string()
    };

    vec![ConnectedSiteRow {
        site_id: "default".to_string(),
        name,
        site_url: raw_url.to_string(),
        deployment_label,
        auth_label,
        enabled: true,
        is_active: true,
        sync_status,
    }]
}

pub(super) fn draw_connected_sites(
    frame: &mut Frame,
    area: Rect,
    ui: &mut UiState,
    sites: &[ConnectedSiteRow],
    active_scope_label: Option<&str>,
) {
    let theme = &ui.theme;
    // Register Connected Sites container BEFORE header buttons & site rows.
    ui.hitmap.add(area, HitTarget::DirectorySitesPane);
    if area.width < 10 || area.height < 3 {
        return;
    }

    let content_rect = Rect::new(area.x, area.y, area.width, area.height.saturating_sub(1));
    draw_horizontal_hairline(
        frame,
        area.x,
        area.bottom().saturating_sub(1),
        area.width,
        theme.subtle_style(),
    );
    if content_rect.width == 0 || content_rect.height < 2 {
        return;
    }

    let w = content_rect.width as usize;
    let enabled_count = sites.iter().filter(|s| s.enabled).count();
    let available_body = content_rect.height.saturating_sub(2) as usize;
    let max_site_rows = if available_body >= 2 {
        available_body.saturating_sub(1)
    } else {
        0
    };
    let (scroll, window) = visible_window(
        ui.directory_ui.selected_site,
        ui.directory_ui.site_scroll,
        max_site_rows,
        sites.len(),
    );
    ui.directory_ui.site_scroll = scroll;

    let mut lines = Vec::new();

    // Section title + scroll hint + clickable active scope badge
    let mut title = format!(
        " Connected Sites & Accounts ({enabled_count}/{})",
        sites.len()
    );
    if max_site_rows > 0 && (window.start > 0 || window.end < sites.len()) {
        let up = if window.start > 0 { "▲" } else { "" };
        let down = if window.end < sites.len() { "▼" } else { "" };
        title.push_str(&format!(" {up}{down}"));
    }
    let scope_badge = format_scope_badge(active_scope_label, theme);
    let title_w = title.width();
    let badge_w = scope_badge.width();
    if w > title_w + badge_w + 2 {
        let badge_x = content_rect.x.saturating_add((title_w + 2) as u16);
        ui.hitmap.add_line(
            badge_x,
            content_rect.y,
            badge_w as u16,
            HitTarget::Button(ButtonId::SiteSwitcher),
        );
        lines.push(Line::from(vec![
            Span::styled(title, theme.title(true)),
            Span::raw("  "),
            scope_badge,
        ]));
    } else {
        lines.push(Line::from(Span::styled(
            truncate_width(&title, w),
            theme.title(true),
        )));
    }

    if available_body >= 2 {
        let cols = ConnectedSitesColumns::for_width(w);
        lines.push(cols.header_line(theme));

        if sites.is_empty() {
            lines.push(Line::from(Span::styled(
                truncate_width("  No connected sites configured yet.", w),
                theme.muted_style(),
            )));
        } else {
            for (offset, idx) in window.enumerate() {
                let site = &sites[idx];
                lines.push(cols.row_line(site, theme));
                let row_y = content_rect.y + 2 + offset as u16;
                ui.hitmap.add_line(
                    content_rect.x,
                    row_y,
                    content_rect.width,
                    HitTarget::DirectorySiteRow(idx),
                );
            }
        }
    } else if available_body == 1 {
        let summary = if sites.is_empty() {
            "  No connected sites configured yet.".to_string()
        } else {
            let names: Vec<&str> = sites.iter().map(|s| s.name.as_str()).collect();
            format!("  Sites: {}", names.join(", "))
        };
        lines.push(Line::from(Span::styled(
            truncate_width(&summary, w),
            theme.muted_style(),
        )));
    }

    let body_rect = Rect::new(
        content_rect.x,
        content_rect.y,
        content_rect.width,
        content_rect.height.saturating_sub(1),
    );
    frame.render_widget(Paragraph::new(lines), body_rect);

    let hint_y = content_rect.y + content_rect.height.saturating_sub(1);
    let switch_lbl = "Ctrl+S switch site";
    let switch_x = content_rect.x.saturating_add(1);
    if switch_x < content_rect.right() {
        let switch_w =
            (switch_lbl.width() as u16).min(content_rect.right().saturating_sub(switch_x));
        ui.hitmap.add_line(
            switch_x,
            hint_y,
            switch_w,
            HitTarget::Button(ButtonId::SiteSwitcher),
        );
    }
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_width(
                " Ctrl+S switch site · atlassian sites add / atlassian login --oauth",
                w,
            ),
            Style::default().fg(theme.muted).add_modifier(Modifier::DIM),
        )),
        Rect::new(content_rect.x, hint_y, content_rect.width, 1),
    );
}

struct ConnectedSitesColumns {
    name_w: usize,
    url_w: usize,
    deploy_w: usize,
    auth_w: usize,
    state_w: usize,
    sync_w: usize,
}

impl ConnectedSitesColumns {
    fn for_width(total_w: usize) -> Self {
        // Reserve 3 chars for leading indent + active/enabled mark (` ✓ ` / `   `) and 1-space gaps.
        if total_w >= 104 {
            let fixed = 3 + 14 + 1 + 12 + 1 + 14 + 1 + 6 + 1 + 16;
            let extra = total_w.saturating_sub(fixed);
            let url_w = extra.clamp(20, 34);
            let sync_w = total_w.saturating_sub(3 + 14 + 1 + url_w + 1 + 12 + 1 + 14 + 1 + 6 + 1);
            Self {
                name_w: 14,
                url_w,
                deploy_w: 12,
                auth_w: 14,
                state_w: 6,
                sync_w: sync_w.max(10),
            }
        } else if total_w >= 76 {
            let url_w = total_w
                .saturating_sub(3 + 12 + 1 + 11 + 1 + 12 + 1 + 6 + 1 + 12)
                .max(12);
            Self {
                name_w: 12,
                url_w,
                deploy_w: 11,
                auth_w: 12,
                state_w: 6,
                sync_w: 12,
            }
        } else {
            let sync_w = total_w
                .saturating_sub(3 + 12 + 1 + 11 + 1 + 12 + 1 + 6 + 1)
                .max(6);
            Self {
                name_w: 12,
                url_w: 0,
                deploy_w: 11,
                auth_w: 12,
                state_w: 6,
                sync_w,
            }
        }
    }

    fn header_line(&self, theme: &crate::ui::theme::Theme) -> Line<'static> {
        let mut s = format!("   {:<nw$} ", "Name", nw = self.name_w);
        if self.url_w > 0 {
            s.push_str(&format!("{:<uw$} ", "URL", uw = self.url_w));
        }
        s.push_str(&format!(
            "{:<dw$} {:<aw$} {:<sw$} {:<yw$}",
            "Deployment",
            "Auth",
            "State",
            "Sync",
            dw = self.deploy_w,
            aw = self.auth_w,
            sw = self.state_w,
            yw = self.sync_w,
        ));
        let style = if theme.no_color {
            Style::default().add_modifier(Modifier::DIM | Modifier::BOLD)
        } else {
            Style::default()
                .fg(theme.fg_muted)
                .add_modifier(Modifier::BOLD)
        };
        Line::from(Span::styled(s, style))
    }

    fn row_line(&self, site: &ConnectedSiteRow, theme: &crate::ui::theme::Theme) -> Line<'static> {
        let base_style = if site.enabled {
            Style::default().fg(theme.fg)
        } else {
            theme.muted_style()
        };
        let active_mark = if site.is_active { " ✓ " } else { "   " };
        let active_style = if site.is_active {
            if theme.no_color {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.success)
                    .add_modifier(Modifier::BOLD)
            }
        } else {
            theme.muted_style()
        };

        let name = pad_col(&site.name, self.name_w);
        let deploy = pad_col(&site.deployment_label, self.deploy_w);
        let auth = pad_col(&site.auth_label, self.auth_w);
        let state_raw = if site.enabled { "● On" } else { "○ Off" };
        let state = pad_col(state_raw, self.state_w);
        let sync = pad_col(&site.sync_status, self.sync_w);

        let state_style = if site.enabled {
            if theme.no_color {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.success)
            }
        } else {
            theme.muted_style()
        };

        let auth_style = if theme.no_color {
            base_style
        } else if site.auth_label.to_ascii_lowercase().contains("oauth") {
            Style::default().fg(theme.accent_soft)
        } else if site.auth_label.to_ascii_lowercase().contains("not signed") {
            Style::default().fg(theme.warning)
        } else {
            Style::default().fg(theme.fg_secondary)
        };

        let sync_style = if theme.no_color {
            base_style
        } else if site.sync_status.to_ascii_lowercase().contains("err")
            || site.sync_status.to_ascii_lowercase().contains("fail")
        {
            Style::default().fg(theme.error)
        } else if site.sync_status.to_ascii_lowercase().contains("syncing") {
            Style::default().fg(theme.accent_soft)
        } else {
            theme.muted_style()
        };

        let mut spans = vec![
            Span::styled(active_mark, active_style),
            Span::styled(
                format!("{name} "),
                if site.is_active {
                    theme.accent_style()
                } else {
                    base_style.add_modifier(Modifier::BOLD)
                },
            ),
        ];
        if self.url_w > 0 {
            let url = pad_col(site.display_url(), self.url_w);
            spans.push(Span::styled(format!("{url} "), theme.muted_style()));
        }
        spans.push(Span::styled(format!("{deploy} "), base_style));
        spans.push(Span::styled(format!("{auth} "), auth_style));
        spans.push(Span::styled(format!("{state} "), state_style));
        spans.push(Span::styled(sync, sync_style));
        Line::from(spans)
    }
}

fn pad_col(text: &str, width: usize) -> String {
    let fitted = truncate_width(text, width);
    let pad = width.saturating_sub(fitted.width());
    if pad == 0 {
        fitted
    } else {
        format!("{fitted}{}", " ".repeat(pad))
    }
}
