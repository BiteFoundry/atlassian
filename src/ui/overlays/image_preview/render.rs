//! Rendering implementation for [`ImagePreviewOverlay`].

use bitefoundry_tui_preview::{crop_cache_key, mask_pixel_cells, DEFAULT_ZOOM_PCT};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
    },
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    img_preview::RenderedTerminalImage,
    models::AttachmentItem,
    ui::{
        app::{AppState, UiState},
        doc_view::truncate_width,
        hitmap::{ButtonId, HitMap, HitTarget},
        overlays::{modal_pill_secondary, register_modal_chrome, render_button_bar},
        theme::Theme,
    },
};

use super::{ImagePreviewOverlay, PendingPixelGraphic};

impl ImagePreviewOverlay {
    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        app: &AppState,
        ui: &UiState,
        hitmap: &mut HitMap,
    ) {
        let _ = self.draw_with_pending(frame, area, app, ui, hitmap);
    }

    /// Draws the image preview modal and returns any pending synchronized pixel graphic placement.
    pub fn draw_with_pending(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        app: &AppState,
        ui: &UiState,
        hitmap: &mut HitMap,
    ) -> Option<PendingPixelGraphic> {
        let theme = &ui.theme;
        let rect = Self::modal_rect(area);
        bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);
        let modal_style = Style::default().bg(theme.card_bg).fg(theme.fg);

        let Some(cur) = self.current().cloned() else {
            render_empty_preview(frame, rect, modal_style, theme, hitmap);
            return None;
        };

        let cached_entry = self.lookup_cached(area, app);
        let rendered_ref = cached_entry.as_ref().map(|(_, img)| *img);
        let inner = self.render_preview_frame(frame, rect, &cur, rendered_ref, theme, hitmap);
        if inner.width == 0 || inner.height < 2 {
            return None;
        }

        let (header_area, img_area, footer_area) = Self::content_areas(area);
        if let Some(hdr) = header_area {
            self.render_preview_header(frame, hdr, &cur, rendered_ref, theme, hitmap);
        }

        let pending = self.render_image_body(frame, img_area, cached_entry, modal_style, theme);

        let pill = modal_pill_secondary(theme);
        render_button_bar(
            frame,
            footer_area,
            &[
                ("[←]", ButtonId::OverlayImagePrev, pill),
                ("[→]", ButtonId::OverlayImageNext, pill),
                ("[-]", ButtonId::OverlayImageZoomOut, pill),
                ("[+]", ButtonId::OverlayImageZoomIn, pill),
                ("[Fit]", ButtonId::OverlayImageFit, pill),
                ("[d] Download", ButtonId::DownloadAttachment, pill),
                ("[o] Browser", ButtonId::OpenBrowser, pill),
            ],
            Some("· Wheel scroll · p protocol · Esc close"),
            theme,
            hitmap,
        );

        pending
    }

    fn zoom_label(&self) -> String {
        if self.fit_to_window && self.zoom_pct == DEFAULT_ZOOM_PCT {
            "Fit".to_string()
        } else {
            format!("{}%", self.zoom_pct)
        }
    }

    fn render_preview_frame(
        &self,
        frame: &mut Frame,
        rect: Rect,
        cur: &AttachmentItem,
        rendered: Option<&RenderedTerminalImage>,
        theme: &Theme,
        hitmap: &mut HitMap,
    ) -> Rect {
        let modal_style = Style::default().bg(theme.card_bg).fg(theme.fg);
        let close_w = "[✕ Esc]".width() as u16;
        let show_close_pill = rect.width >= 16;
        let title_budget = rect
            .width
            .saturating_sub(2 + if show_close_pill { close_w + 2 } else { 0 })
            as usize;
        let dim_info = match rendered {
            Some(img) => format!(" · {}x{} {}", img.width_px, img.height_px, img.format_label),
            None => String::new(),
        };
        let zoom_label = self.zoom_label();
        let title = format!(
            " {} — {} ({}/{}){} · {} [{}] ",
            self.owner_label,
            cur.filename,
            self.index + 1,
            self.items.len(),
            dim_info,
            zoom_label,
            self.protocol.label()
        );

        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .style(modal_style)
            .title(Line::from(Span::styled(
                truncate_width(&title, title_budget),
                theme.title(true),
            )))
            .border_style(theme.border_style(true));
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        register_modal_chrome(rect, frame, theme, hitmap, true);
        inner
    }

    fn render_image_body(
        &mut self,
        frame: &mut Frame,
        img_area: Rect,
        cached_entry: Option<(String, &RenderedTerminalImage)>,
        modal_style: Style,
        theme: &Theme,
    ) -> Option<PendingPixelGraphic> {
        let Some((cache_key, rendered)) = cached_entry else {
            if let Some(err) = &self.error {
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        format!(" Failed to load/decode image: {err}"),
                        Style::default().fg(theme.error),
                    ))
                    .style(modal_style),
                    img_area,
                );
            } else {
                frame.render_widget(
                    Paragraph::new(Span::styled(" Loading image…", theme.muted_style()))
                        .style(modal_style),
                    img_area,
                );
            }
            return None;
        };

        let (avail_w, avail_h, show_scrollbar, max_scroll_x, max_scroll_y) =
            self.viewport_layout(img_area, rendered);
        self.scroll_y = self.scroll_y.min(max_scroll_y);
        self.scroll_x = self.scroll_x.min(max_scroll_x);
        let sx = self.scroll_x;
        let sy = self.scroll_y;

        let is_pixel = rendered.protocol.is_pixel() && rendered.pixel_payload.is_some();
        let total_rows = if is_pixel {
            rendered.rows
        } else {
            rendered.lines.len() as u16
        };
        let draw_w = rendered.cols.saturating_sub(sx).min(avail_w);
        let draw_h = total_rows.saturating_sub(sy).min(avail_h);
        let x_pad = avail_w.saturating_sub(draw_w) / 2;
        let y_pad = avail_h.saturating_sub(draw_h) / 2;
        let target_rect = Rect::new(
            img_area.x.saturating_add(x_pad),
            img_area.y.saturating_add(y_pad),
            draw_w,
            draw_h,
        );

        let mut pending = None;
        if is_pixel {
            if target_rect.width > 0 && target_rect.height > 0 {
                let effective_key = crop_cache_key(
                    &cache_key,
                    sx,
                    sy,
                    avail_w,
                    avail_h,
                    rendered.cols,
                    rendered.rows,
                );
                pending = Some(PendingPixelGraphic::new(
                    effective_key.clone(),
                    target_rect,
                    rendered.protocol,
                    None,
                ));
                if self.active_pixel_graphic.as_ref()
                    == Some(&(effective_key, target_rect, rendered.protocol))
                {
                    mask_pixel_cells(frame.buffer_mut(), target_rect);
                }
            }
        } else if target_rect.width > 0 && target_rect.height > 0 {
            let start = (sy as usize).min(rendered.lines.len());
            let end = start
                .saturating_add(target_rect.height as usize)
                .min(rendered.lines.len());
            let visible_lines = rendered.lines[start..end].to_vec();
            frame.render_widget(Paragraph::new(visible_lines).scroll((0, sx)), target_rect);
        }

        if show_scrollbar {
            let sb_area = Rect::new(
                img_area.right().saturating_sub(1),
                img_area.y,
                1,
                img_area.height,
            );
            let mut sb_state =
                ScrollbarState::new(max_scroll_y.saturating_add(1) as usize).position(sy as usize);
            let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_style(Style::default().fg(theme.accent))
                .track_style(theme.muted_style());
            frame.render_stateful_widget(scrollbar, sb_area, &mut sb_state);
        }

        pending
    }

    fn render_preview_header(
        &self,
        frame: &mut Frame,
        hdr: Rect,
        cur: &AttachmentItem,
        rendered: Option<&RenderedTerminalImage>,
        theme: &Theme,
        hitmap: &mut HitMap,
    ) {
        let modal_style = Style::default().bg(theme.card_bg).fg(theme.fg);
        let zoom_label = self.zoom_label();
        let proto_label = self.protocol.label();
        let mut spans = Vec::new();
        let mut cx = hdr.x;
        let push_span =
            |spans: &mut Vec<Span<'static>>, cx: &mut u16, text: String, style: Style| {
                let w = text.width() as u16;
                spans.push(Span::styled(text, style));
                *cx = cx.saturating_add(w);
            };

        push_span(
            &mut spans,
            &mut cx,
            format!(" {} ", cur.filename),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        );
        if let Some(img) = rendered {
            push_span(
                &mut spans,
                &mut cx,
                format!("{}x{} {} ", img.width_px, img.height_px, img.format_label),
                theme.muted_style(),
            );
        } else if !cur.mime_type.trim().is_empty() {
            push_span(
                &mut spans,
                &mut cx,
                format!("{} ", cur.mime_type.trim()),
                theme.muted_style(),
            );
        }
        if cur.size > 0 {
            push_span(
                &mut spans,
                &mut cx,
                format!("· {} ", format_file_size(cur.size)),
                theme.muted_style(),
            );
        }
        push_span(
            &mut spans,
            &mut cx,
            format!("· {} ", zoom_label),
            theme.muted_style(),
        );
        let proto_text = format!(" [{proto_label}] ");
        let proto_w = proto_text.width() as u16;
        let proto_x = cx;
        if proto_x < hdr.right() {
            let hit_w = proto_w.min(hdr.right().saturating_sub(proto_x));
            hitmap.add_line(
                proto_x,
                hdr.y,
                hit_w,
                HitTarget::Button(ButtonId::OverlayImageProtocol),
            );
        }
        push_span(
            &mut spans,
            &mut cx,
            proto_text,
            Style::default()
                .bg(theme.chip_bg)
                .fg(theme.chip_fg)
                .add_modifier(Modifier::BOLD),
        );
        frame.render_widget(Paragraph::new(Line::from(spans)).style(modal_style), hdr);
    }
}

fn render_empty_preview(
    frame: &mut Frame,
    rect: Rect,
    modal_style: Style,
    theme: &Theme,
    hitmap: &mut HitMap,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .style(modal_style)
        .title(Line::from(Span::styled(
            " Image Preview ",
            theme.title(true),
        )))
        .border_style(theme.border_style(true));
    frame.render_widget(
        Paragraph::new("No image attachments to display").block(block),
        rect,
    );
    register_modal_chrome(rect, frame, theme, hitmap, true);
}

fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else if bytes as f64 >= KB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else {
        format!("{bytes} B")
    }
}
