//! Confluence Wiki Reader pane, document builder, caching, and action bar.

use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

use bitefoundry_html::layout::{wrap_styled_spans, WrapPrefix};
use bitefoundry_tui_mouse::{render_scrollbar, ScrollbarGeom, ScrollbarStyle};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
    Frame,
};
use rustc_hash::FxHasher;
use unicode_width::UnicodeWidthStr;

use crate::{
    config::DensityMode,
    models::PageDetail,
    ui::{
        app::{
            AppState, CachedLineHit, CachedRenderedDoc, PaneFocus, SegmentedDocBuilder, UiState,
        },
        chrome::draw_horizontal_hairline,
        doc_view::{render_blocks_or_markdown_cached, theme_render_sig, truncate_width},
        hitmap::{ButtonId, HitMap, HitTarget, ScrollbarId},
    },
};

type WikiLineHit = CachedLineHit;

const PREFIX_TAG_WIKI_BODY: u8 = 1;
const PREFIX_TAG_WIKI_COMMENT: u8 = 3;

const WIKI_ACTION_BUTTONS: &[(&str, ButtonId)] = &[
    ("[e]Edit", ButtonId::Edit),
    ("[n]Child Page", ButtonId::NewItem),
    ("[c]Comment", ButtonId::Comment),
    ("[t]TOC", ButtonId::ToggleToc),
    ("[H: HTML]", ButtonId::HtmlPreview),
    ("[Ctrl+F]Upload", ButtonId::UploadAttachment),
    ("[d]Download", ButtonId::DownloadAttachment),
    ("[v]Image", ButtonId::ImagePreview),
    ("[g]Links", ButtonId::CrossLinks),
    ("[o]Open", ButtonId::OpenBrowser),
];

pub(super) fn draw_wiki_reader(frame: &mut Frame, area: Rect, app: &AppState, ui: &mut UiState) {
    let theme = &ui.theme;
    let focused = ui.focus == PaneFocus::Main;
    ui.hitmap.add(area, HitTarget::DetailPane);

    if area.width < 6 || area.height < 3 {
        return;
    }

    let title = match &app.active_page {
        Some(p) => format!(" {} — Wiki Reader", p.summary.title),
        None => " Confluence Wiki Reader".to_string(),
    };
    let hdr_rect = Rect::new(area.x, area.y, area.width, 1);
    let focus_mark = if focused { ui.icons.chevron_right } else { " " };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_width(&format!("{focus_mark}{title}"), area.width as usize),
            theme.title(focused),
        ))),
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
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    ui.detail_body_rect = inner;

    let Some(page) = &app.active_page else {
        ui.confluence_ui.reader_max_scroll = 0;
        ui.confluence_ui.reader_scroll = 0;
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  Select a Confluence page from the tree or press [n] to create a new page.",
                    theme.muted_style(),
                )),
            ])
            .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    };

    let cache_key = wiki_render_cache_key(page, inner.width, app, ui);
    let cached = if let Some(hit) = ui.wiki_render_cache.get(cache_key) {
        hit
    } else {
        let built = build_wiki_reader_doc(page, inner.width, app, ui);
        ui.wiki_render_cache.insert(cache_key, built.clone());
        built
    };
    let total_lines = cached.total_lines();
    let max_scroll = total_lines.saturating_sub(inner.height as usize) as u16;
    let clamped_scroll = ui.confluence_ui.reader_scroll.min(max_scroll);
    let action_row_u16 = cached.action_row as u16;
    let scroll_usize = clamped_scroll as usize;
    let vis_end = scroll_usize
        .saturating_add(inner.height as usize)
        .min(total_lines);
    let visible_lines = cached.slice_lines(scroll_usize, vis_end);

    ui.confluence_ui.reader_max_scroll = max_scroll;
    ui.confluence_ui.reader_scroll = clamped_scroll;

    // Register clickable action bar buttons whenever the action bar row is visible.
    if clamped_scroll <= action_row_u16 {
        let vis_row = action_row_u16 - clamped_scroll;
        if vis_row < inner.height {
            register_wiki_action_buttons(inner.x, inner.y + vis_row, inner.width, &mut ui.hitmap);
        }
    }

    // Register visible breadcrumb segments, attachment rows, and [c] Add Comment prompt in O(log H + visible).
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

    frame.render_widget(Paragraph::new(visible_lines), inner);

    if max_scroll > 0 && inner.width > 2 && inner.height > 0 {
        let track = Rect::new(inner.right().saturating_sub(1), inner.y, 1, inner.height);
        let geom = ScrollbarGeom::new(
            track,
            total_lines,
            usize::from(inner.height),
            usize::from(clamped_scroll),
        );
        ui.hitmap.add(
            track,
            HitTarget::Scrollbar {
                id: ScrollbarId::WikiReader,
                geom,
            },
        );
        if ui.hover.is_hovered(inner)
            || ui.scrollbar_drag.active_id() == Some(ScrollbarId::WikiReader)
        {
            render_scrollbar(
                frame.buffer_mut(),
                geom,
                ui.theme.muted_style(),
                Style::default().fg(ui.theme.accent),
                ScrollbarStyle::TrackAndThumb,
            );
        }
    }
}

fn wiki_render_cache_key(page: &PageDetail, width: u16, app: &AppState, ui: &UiState) -> u64 {
    let mut h = FxHasher::default();
    width.hash(&mut h);
    (app.config.density == DensityMode::Compact).hash(&mut h);
    theme_render_sig(&ui.theme).hash(&mut h);
    ui.inline_images.hash(&mut h);
    ui.show_hrefs.hash(&mut h);
    if ui.inline_images {
        app.image_cache.len().hash(&mut h);
        app.image_cache.total_bytes().hash(&mut h);
    }
    page.summary.id.hash(&mut h);
    page.summary.space_key.hash(&mut h);
    page.summary.title.hash(&mut h);
    page.summary.version_number.hash(&mut h);
    page.summary.updated_at.hash(&mut h);
    page.summary.author_id.hash(&mut h);
    page.summary.author_name.hash(&mut h);
    page.labels.hash(&mut h);
    if page.blocks.is_empty() {
        page.body_markdown.hash(&mut h);
    } else {
        page.blocks.hash(&mut h);
    }
    for anc in &page.ancestors {
        anc.id.hash(&mut h);
        anc.title.hash(&mut h);
    }
    for att in &page.attachments {
        att.id.hash(&mut h);
        att.filename.hash(&mut h);
        att.size.hash(&mut h);
        att.mime_type.hash(&mut h);
    }
    for c in &page.comments {
        c.id.hash(&mut h);
        c.author_id.hash(&mut h);
        c.author_name.hash(&mut h);
        c.created_at.hash(&mut h);
        if c.blocks.is_empty() {
            c.body_markdown.hash(&mut h);
        } else {
            c.blocks.hash(&mut h);
        }
    }
    h.finish()
}

fn register_wiki_action_buttons(x: u16, row: u16, width: u16, hitmap: &mut HitMap) {
    let mut cx = x + 1;
    let max_x = x.saturating_add(width);
    for &(label, btn) in WIKI_ACTION_BUTTONS {
        let w = label.width() as u16;
        if cx.saturating_add(w) > max_x {
            break;
        }
        hitmap.add_line(cx, row, w, HitTarget::Button(btn));
        cx = cx.saturating_add(w + 1);
    }
}

pub(super) fn build_wiki_reader_doc(
    page: &PageDetail,
    width: u16,
    app: &AppState,
    ui: &UiState,
) -> CachedRenderedDoc {
    let theme = &ui.theme;
    let is_compact = app.config.density == DensityMode::Compact;
    let w = (width as usize).max(20);
    let mut doc = SegmentedDocBuilder::default();

    let teal_style = if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.confluence_teal)
    };
    let teal_bold = teal_style.add_modifier(Modifier::BOLD);

    let action_row = append_wiki_header_and_actions(page, w, teal_style, ui, &mut doc);

    // 5. Wiki body (cached per-section as Arc<[Line<'static>]>)
    let body_md = (!page.body_markdown.trim().is_empty()).then_some(page.body_markdown.as_str());
    let body_seg = if page.blocks.is_empty() && body_md.is_none() {
        Arc::from([])
    } else {
        render_blocks_or_markdown_cached(
            &page.blocks,
            body_md,
            w.saturating_sub(1) as u16,
            theme,
            Some(&app.image_cache),
            ui.inline_images,
            ui.show_hrefs,
            &[Span::raw(" ")],
            PREFIX_TAG_WIKI_BODY,
        )
    };
    if body_seg.is_empty() && page.blocks.is_empty() {
        doc.push_line(Line::from(Span::styled(
            " (empty page body)",
            theme.muted_style(),
        )));
    } else {
        doc.push_segment(body_seg);
    }
    if !is_compact {
        doc.push_line(Line::from(""));
    }

    append_wiki_attachments(page, w, is_compact, teal_bold, ui, &mut doc);
    append_wiki_comments(page, w, is_compact, teal_bold, ui, &mut doc);

    doc.finish(action_row)
}

fn append_wiki_header_and_actions(
    page: &PageDetail,
    w: usize,
    teal_style: Style,
    ui: &UiState,
    doc: &mut SegmentedDocBuilder,
) -> usize {
    let theme = &ui.theme;
    let s = &page.summary;

    // 1. Breadcrumb: SPACE > Ancestor > Title
    let breadcrumb_line_idx = doc.len();
    let mut crumb_parts = vec![s.space_key.clone()];
    let mut cx = 1usize + s.space_key.width() + 3; // leading " " + space_key + " > "
    for (idx, anc) in page.ancestors.iter().enumerate() {
        let anc_w = anc.title.width();
        if cx < w && anc_w > 0 {
            let clipped_w = anc_w.min(w.saturating_sub(cx));
            if clipped_w > 0 {
                doc.push_hit(WikiLineHit {
                    line_idx: breadcrumb_line_idx,
                    x_offset: cx as u16,
                    width: Some(clipped_w as u16),
                    target: HitTarget::WikiBreadcrumb(idx),
                });
            }
        }
        cx = cx.saturating_add(anc_w + 3);
        crumb_parts.push(anc.title.clone());
    }
    crumb_parts.push(s.title.clone());
    doc.push_line(Line::from(Span::styled(
        truncate_width(&format!(" {}", crumb_parts.join(" > ")), w),
        teal_style,
    )));

    // 2. Title
    doc.extend_lines(wrap_styled_spans(
        &[Span::styled(
            s.title.clone(),
            Style::default().add_modifier(Modifier::BOLD),
        )],
        w,
        WrapPrefix {
            first: &[Span::raw(" ")],
            cont: &[Span::raw(" ")],
        },
    ));

    // 3. Metadata: v{N} · Author · Updated · #labels
    let author = s.author_label();
    let labels = if page.labels.is_empty() {
        String::new()
    } else {
        format!(
            " · {}",
            page.labels
                .iter()
                .map(|l| format!("#{l}"))
                .collect::<Vec<_>>()
                .join(" ")
        )
    };
    doc.extend_lines(wrap_styled_spans(
        &[Span::styled(
            format!(
                "v{} · {author} · {}{labels}",
                s.version_number, s.updated_at
            ),
            theme.muted_style(),
        )],
        w,
        WrapPrefix {
            first: &[Span::raw(" ")],
            cont: &[Span::raw(" ")],
        },
    ));

    // 4. Action bar
    let action_row = doc.len();
    let action_style = if theme.no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(theme.accent)
    };
    let action_bar = format!(
        " {}",
        WIKI_ACTION_BUTTONS
            .iter()
            .map(|(lbl, _)| *lbl)
            .collect::<Vec<_>>()
            .join(" ")
    );
    doc.push_line(Line::from(Span::styled(
        truncate_width(&action_bar, w),
        action_style,
    )));
    doc.push_line(Line::from(Span::styled(
        "─".repeat(w.min(120)),
        theme.subtle_style(),
    )));
    action_row
}

fn append_wiki_attachments(
    page: &PageDetail,
    w: usize,
    is_compact: bool,
    teal_bold: Style,
    ui: &UiState,
    doc: &mut SegmentedDocBuilder,
) {
    let theme = &ui.theme;
    // 6. Attachments
    if page.attachments.is_empty() {
        return;
    }
    doc.push_line(Line::from(Span::styled(
        format!(
            " ▾ Attachments ({}) — [d] Download · [v] Preview",
            page.attachments.len()
        ),
        teal_bold,
    )));
    let file_style = if theme.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.chip_fg)
    };
    for (idx, att) in page.attachments.iter().enumerate() {
        let kb = (att.size / 1024).max(1);
        let start_idx = doc.len();
        let wrapped = wrap_styled_spans(
            &[
                Span::styled(att.filename.clone(), file_style),
                Span::styled(
                    format!(" ({kb} KB · {})", att.mime_type),
                    theme.muted_style(),
                ),
            ],
            w,
            WrapPrefix {
                first: &[Span::raw("  • ")],
                cont: &[Span::raw("    ")],
            },
        );
        for offset in 0..wrapped.len() {
            doc.push_hit(WikiLineHit {
                line_idx: start_idx + offset,
                x_offset: 0,
                width: None,
                target: HitTarget::Attachment(idx),
            });
        }
        doc.extend_lines(wrapped);
    }
    if !is_compact {
        doc.push_line(Line::from(""));
    }
}

fn append_wiki_comments(
    page: &PageDetail,
    w: usize,
    is_compact: bool,
    teal_bold: Style,
    ui: &UiState,
    doc: &mut SegmentedDocBuilder,
) {
    let theme = &ui.theme;
    // 7. Footer comments
    let comment_hdr_prefix = format!(" ▾ Page Comments ({}) — ", page.comments.len());
    let comment_btn_lbl = "[c] Add Comment";
    if comment_hdr_prefix.width() + comment_btn_lbl.width() <= w {
        doc.push_hit(WikiLineHit {
            line_idx: doc.len(),
            x_offset: comment_hdr_prefix.width() as u16,
            width: Some(comment_btn_lbl.width() as u16),
            target: HitTarget::Button(ButtonId::Comment),
        });
        doc.push_line(Line::from(Span::styled(
            format!("{comment_hdr_prefix}{comment_btn_lbl}"),
            teal_bold,
        )));
    } else {
        doc.extend_lines(wrap_styled_spans(
            &[Span::styled(
                format!("▾ Page Comments ({})", page.comments.len()),
                teal_bold,
            )],
            w,
            WrapPrefix {
                first: &[Span::raw(" ")],
                cont: &[Span::raw("   ")],
            },
        ));
        let btn_line_idx = doc.len();
        doc.push_hit(WikiLineHit {
            line_idx: btn_line_idx,
            x_offset: 3,
            width: Some(comment_btn_lbl.width() as u16),
            target: HitTarget::Button(ButtonId::Comment),
        });
        doc.extend_lines(wrap_styled_spans(
            &[Span::styled(comment_btn_lbl, teal_bold)],
            w,
            WrapPrefix {
                first: &[Span::raw("   ")],
                cont: &[Span::raw("   ")],
            },
        ));
    }
    if page.comments.is_empty() {
        doc.push_line(Line::from(Span::styled(
            "  (no comments)",
            theme.muted_style(),
        )));
    } else {
        for c in &page.comments {
            let author_style = if theme.no_color {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.author(&c.author_name))
                    .add_modifier(Modifier::BOLD)
            };
            doc.push_line(Line::from(vec![
                Span::styled(format!("  {} ", c.author_label()), author_style),
                Span::styled(c.created_at.clone(), theme.muted_style()),
            ]));
            let c_seg = render_blocks_or_markdown_cached(
                &c.blocks,
                Some(&c.body_markdown),
                w as u16,
                theme,
                None,
                false,
                ui.show_hrefs,
                &[Span::raw("    ")],
                PREFIX_TAG_WIKI_COMMENT,
            );
            doc.push_segment(c_seg);
            if !is_compact {
                doc.push_line(Line::from(""));
            }
        }
    }
}
