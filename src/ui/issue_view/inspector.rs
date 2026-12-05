//! Shared Native Jira Issue Inspector pane renderer, cache keying, and action buttons.

use std::hash::{Hash, Hasher};

use bitefoundry_tui_mouse::{render_scrollbar, ScrollbarGeom, ScrollbarStyle};
use ratatui::{
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
    Frame,
};
use rustc_hash::FxHasher;
use unicode_width::UnicodeWidthStr;

use crate::{
    config::DensityMode,
    models::IssueDetail,
    ui::{
        app::{AppState, UiState, WorkspaceTab},
        chrome::{draw_horizontal_hairline, fill_surface},
        doc_view::{theme_render_sig, truncate_width},
        hitmap::{ButtonId, HitMap, HitTarget, ScrollbarId},
    },
};

use super::inspector_doc::build_issue_inspector_doc;

const COMPACT_ISSUE_ACTION_BUTTONS: &[(&str, ButtonId)] = &[
    ("[m]Move", ButtonId::Transition),
    ("[i]Me", ButtonId::AssignToMe),
    ("[a]Assign", ButtonId::Assignee),
    ("[c]Comment", ButtonId::Comment),
    ("[e]Edit", ButtonId::Edit),
    ("[H: HTML]", ButtonId::HtmlPreview),
    ("[g]Links", ButtonId::CrossLinks),
    ("[v]Img", ButtonId::ImagePreview),
    ("[o]Open", ButtonId::OpenBrowser),
];

const FULL_ISSUE_ACTION_BUTTONS: &[(&str, ButtonId)] = &[
    ("[m]Transition", ButtonId::Transition),
    ("[i]Assign Me", ButtonId::AssignToMe),
    ("[a]Assignee", ButtonId::Assignee),
    ("[c]Comment", ButtonId::Comment),
    ("[e]Edit", ButtonId::Edit),
    ("[n]New", ButtonId::NewItem),
    ("[H: HTML]", ButtonId::HtmlPreview),
    ("[Ctrl+F]Attach", ButtonId::UploadAttachment),
    ("[v]Image", ButtonId::ImagePreview),
    ("[g]Links", ButtonId::CrossLinks),
    ("[o]Open", ButtonId::OpenBrowser),
];

pub(super) fn issue_action_buttons(compact: bool) -> &'static [(&'static str, ButtonId)] {
    if compact {
        COMPACT_ISSUE_ACTION_BUTTONS
    } else {
        FULL_ISSUE_ACTION_BUTTONS
    }
}

/// Shared Native Jira Issue Inspector renderer (used in Tab 1 Main & Tab 0 Right Drawer).
pub fn draw_issue_inspector_pane(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &mut UiState,
    focused: bool,
    scroll: u16,
    compact_drawer: bool,
) {
    let theme = &ui.theme;
    let pane_surface = if compact_drawer {
        theme.surface_style(theme.bg_sidebar)
    } else {
        theme.surface_style(theme.bg_canvas)
    };
    fill_surface(frame, area, pane_surface);
    ui.hitmap.add(area, HitTarget::DetailPane);

    if area.width < 6 || area.height < 3 {
        return;
    }

    draw_inspector_header(frame, area, app, ui, focused, compact_drawer, pane_surface);

    let inner = Rect::new(
        area.x,
        area.y + 2,
        area.width,
        area.height.saturating_sub(2),
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    ui.detail_body_rect = inner;

    let Some(detail) = &app.active_issue else {
        if ui.active_tab == WorkspaceTab::Board {
            ui.board_ui.detail_max_scroll = 0;
            ui.board_ui.detail_scroll = 0;
        } else {
            ui.issue_ui.detail_max_scroll = 0;
            ui.issue_ui.detail_scroll = 0;
        }
        let empty = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  No issue selected. Pick one from the list or press [n] to create a new issue.",
                ui.theme.muted_style(),
            )),
        ];
        frame.render_widget(
            Paragraph::new(empty)
                .style(pane_surface)
                .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    };

    let cache_key = issue_render_cache_key(detail, inner.width, compact_drawer, app, ui);
    let cached = if let Some(hit) = ui.issue_render_cache.get(cache_key) {
        hit
    } else {
        let built = build_issue_inspector_doc(detail, inner.width, app, ui, compact_drawer);
        ui.issue_render_cache.insert(cache_key, built.clone());
        built
    };
    let total_lines = cached.total_lines();
    let max_scroll = total_lines.saturating_sub(inner.height as usize) as u16;
    let clamped_scroll = scroll.min(max_scroll);
    let action_row_u16 = cached.action_row as u16;
    let scroll_usize = clamped_scroll as usize;
    let vis_end = scroll_usize
        .saturating_add(inner.height as usize)
        .min(total_lines);
    let visible_lines = cached.slice_lines(scroll_usize, vis_end);

    if ui.active_tab == WorkspaceTab::Board {
        ui.board_ui.detail_max_scroll = max_scroll;
        ui.board_ui.detail_scroll = clamped_scroll;
    } else {
        ui.issue_ui.detail_max_scroll = max_scroll;
        ui.issue_ui.detail_scroll = clamped_scroll;
    }

    // Register clickable action bar buttons whenever the action bar row is visible.
    if clamped_scroll <= action_row_u16 {
        let vis_row = action_row_u16 - clamped_scroll;
        if vis_row < inner.height {
            register_issue_action_buttons(
                inner.x,
                inner.y + vis_row,
                inner.width,
                compact_drawer,
                &mut ui.hitmap,
            );
        }
    }

    // Register clickable subtasks, linked issues/pages, attachments, and Add Comment prompt in O(log H + visible).
    for hit in cached.visible_hits(scroll_usize, vis_end) {
        let vis_row = hit.line_idx - scroll_usize;
        let y = inner.y + vis_row as u16;
        let x = inner.x.saturating_add(hit.x_offset);
        if x < inner.right() {
            let max_w = inner.right().saturating_sub(x);
            let w = hit.width.map_or(max_w, |w| w.min(max_w));
            ui.hitmap.add_line(x, y, w, hit.target);
        }
    }

    frame.render_widget(Paragraph::new(visible_lines).style(pane_surface), inner);
    draw_inspector_scrollbar(frame, inner, total_lines, max_scroll, clamped_scroll, ui);
}

fn draw_inspector_header(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    ui: &mut UiState,
    focused: bool,
    compact_drawer: bool,
    pane_surface: Style,
) {
    let theme = &ui.theme;
    let title = match &app.active_issue {
        Some(d) => format!(" {} — Issue Detail", d.summary.key),
        None => " Issue Detail".to_string(),
    };
    let hdr_rect = Rect::new(area.x, area.y, area.width, 1);
    let focus_mark = if focused { "▸" } else { " " };
    if compact_drawer && area.width >= 10 {
        let close_pill = "[✕]";
        let close_w = close_pill.width() as u16;
        let title_budget = (area.width as usize).saturating_sub(close_w as usize + 1);
        let fitted_title = truncate_width(&format!("{focus_mark}{title}"), title_budget);
        let pad = (area.width as usize).saturating_sub(fitted_title.width() + close_w as usize);
        let close_x = hdr_rect.right().saturating_sub(close_w);
        ui.hitmap.add_line(
            close_x,
            hdr_rect.y,
            close_w,
            HitTarget::Button(ButtonId::ToggleDrawer),
        );
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(fitted_title, theme.title(focused)),
                Span::raw(" ".repeat(pad)),
                Span::styled(close_pill, theme.muted_style()),
            ]))
            .style(pane_surface),
            hdr_rect,
        );
    } else {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_width(&format!("{focus_mark}{title}"), area.width as usize),
                theme.title(focused),
            )))
            .style(pane_surface),
            hdr_rect,
        );
    }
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

fn draw_inspector_scrollbar(
    frame: &mut Frame,
    inner: Rect,
    total_lines: usize,
    max_scroll: u16,
    clamped_scroll: u16,
    ui: &mut UiState,
) {
    if max_scroll == 0 || inner.width <= 2 || inner.height == 0 {
        return;
    }
    let sb_id = if ui.active_tab == WorkspaceTab::Board {
        ScrollbarId::BoardDetail
    } else {
        ScrollbarId::IssueDetail
    };
    let track = Rect::new(inner.right().saturating_sub(1), inner.y, 1, inner.height);
    let geom = ScrollbarGeom::new(
        track,
        total_lines,
        usize::from(inner.height),
        usize::from(clamped_scroll),
    );
    ui.hitmap
        .add(track, HitTarget::Scrollbar { id: sb_id, geom });
    if ui.hover.is_hovered(inner) || ui.scrollbar_drag.active_id() == Some(sb_id) {
        render_scrollbar(
            frame.buffer_mut(),
            geom,
            ui.theme.muted_style(),
            Style::default().fg(ui.theme.accent),
            ScrollbarStyle::TrackAndThumb,
        );
    }
}

fn issue_render_cache_key(
    detail: &IssueDetail,
    width: u16,
    compact: bool,
    app: &AppState,
    ui: &UiState,
) -> u64 {
    let mut h = FxHasher::default();
    width.hash(&mut h);
    compact.hash(&mut h);
    (app.config.density == DensityMode::Compact).hash(&mut h);
    theme_render_sig(&ui.theme).hash(&mut h);
    ui.inline_images.hash(&mut h);
    ui.show_hrefs.hash(&mut h);
    if ui.inline_images {
        app.image_cache.len().hash(&mut h);
        app.image_cache.total_bytes().hash(&mut h);
    }
    let s = &detail.summary;
    s.key.hash(&mut h);
    s.project_key.hash(&mut h);
    s.parent_key.hash(&mut h);
    s.summary.hash(&mut h);
    s.status.id.hash(&mut h);
    s.status.name.hash(&mut h);
    (s.status.category as u8).hash(&mut h);
    s.priority.as_ref().map(|p| &p.name).hash(&mut h);
    s.issue_type.name.hash(&mut h);
    s.assignee.as_ref().map(|u| &u.display_name).hash(&mut h);
    s.reporter.as_ref().map(|u| &u.display_name).hash(&mut h);
    s.labels.hash(&mut h);
    s.sprint_name.hash(&mut h);
    s.story_points.map(f64::to_bits).hash(&mut h);
    s.updated_at.hash(&mut h);
    detail.fix_versions.hash(&mut h);
    if detail.description_blocks.is_empty() {
        detail.description_markdown.hash(&mut h);
    } else {
        detail.description_blocks.hash(&mut h);
    }
    for st in &detail.subtasks {
        st.key.hash(&mut h);
        st.summary.hash(&mut h);
        (st.status.category as u8).hash(&mut h);
    }
    for lp in &detail.linked_pages {
        lp.page_id.hash(&mut h);
        lp.title.hash(&mut h);
    }
    for li in &detail.linked_issues {
        li.key.hash(&mut h);
        li.summary.hash(&mut h);
        li.status.name.hash(&mut h);
    }
    for att in &detail.attachments {
        att.id.hash(&mut h);
        att.filename.hash(&mut h);
        att.size.hash(&mut h);
        att.mime_type.hash(&mut h);
    }
    for c in &detail.comments {
        c.id.hash(&mut h);
        c.author.display_name.hash(&mut h);
        c.created_at.hash(&mut h);
        if c.blocks.is_empty() {
            c.body_markdown.hash(&mut h);
        } else {
            c.blocks.hash(&mut h);
        }
    }
    h.finish()
}

fn register_issue_action_buttons(x: u16, row: u16, width: u16, compact: bool, hitmap: &mut HitMap) {
    let buttons = issue_action_buttons(compact);
    let mut cx = x + 1;
    let max_x = x.saturating_add(width);
    for &(label, btn) in buttons {
        let w = label.width() as u16;
        if cx.saturating_add(w) > max_x {
            break;
        }
        hitmap.add_line(cx, row, w, HitTarget::Button(btn));
        cx = cx.saturating_add(w + 1);
    }
}
