//! Rendering and theme conversion for [`HtmlPreviewOverlay`].

use std::sync::Arc;

use bitefoundry_html::{HtmlTheme, RenderedGraphic};
use bitefoundry_tui_preview::mask_pixel_cells;
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
    },
    Frame,
};
use unicode_width::UnicodeWidthStr;

use crate::{
    img_preview::{self, FitBox, TerminalGraphicsCaps},
    ui::{
        app::{AppState, UiState},
        doc_view::truncate_width,
        hitmap::HitMap,
        overlays::{image_preview::PendingPixelGraphic, register_modal_chrome},
        theme::Theme,
    },
};

use super::HtmlPreviewOverlay;

struct RenderedSessionMeta {
    control_count: usize,
    status_text: Option<String>,
}

impl HtmlPreviewOverlay {
    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        _app: &AppState,
        ui: &mut UiState,
        hitmap: &mut HitMap,
    ) {
        let theme = ui.theme.clone();
        let rect = Self::modal_rect(area);
        bitefoundry_tui_chrome::clear_box_area(frame.buffer_mut(), rect);

        self.last_content_rect = Rect::default();
        self.last_mode_pill_rect = Rect::default();
        self.last_browser_pill_rect = Rect::default();

        let modal_style = modal_surface_style(&theme);
        let inner = self.render_modal_frame(frame, rect, &theme, modal_style, hitmap);
        if inner.width == 0 || inner.height < 2 {
            return;
        }

        let (header_area, content_area, footer_area) = split_inner_layout(inner);
        let meta = self.render_body(frame, content_area, &theme, modal_style, ui);

        if let Some(hdr) = header_area {
            self.render_header_bar(frame, hdr, &theme, modal_style, &meta);
        }
        self.render_footer_bar(frame, footer_area, &theme, modal_style);
    }

    fn render_modal_frame(
        &self,
        frame: &mut Frame,
        rect: Rect,
        theme: &Theme,
        modal_style: Style,
        hitmap: &mut HitMap,
    ) -> Rect {
        let close_w = "[✕ Esc]".width() as u16;
        let show_close_pill = rect.width >= 16;
        let title_budget = rect
            .width
            .saturating_sub(2 + if show_close_pill { close_w + 2 } else { 0 })
            as usize;

        let is_md = self.is_markdown();
        let mode_label = if self.is_raw_mode() {
            if is_md {
                "Raw MD"
            } else {
                "Raw HTML"
            }
        } else {
            "Rendered"
        };
        let js_badge = if self.is_js_active() { " · JS" } else { "" };
        let kind_prefix = if is_md {
            "Markdown Preview"
        } else {
            "HTML Preview"
        };
        let title = format!(" {kind_prefix} — {} [{mode_label}{js_badge}] ", self.title);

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

    fn render_body(
        &mut self,
        frame: &mut Frame,
        content_area: Rect,
        theme: &Theme,
        modal_style: Style,
        ui: &mut UiState,
    ) -> RenderedSessionMeta {
        let html_theme = theme_to_html_theme(theme);
        if self.session.is_some() {
            return self.render_session_content(
                frame,
                content_area,
                theme,
                modal_style,
                &html_theme,
                ui,
            );
        }

        if let Some(err) = &self.error {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format!(" Failed to load HTML: {err}"),
                    Style::default().fg(theme.error),
                ))
                .style(modal_style),
                content_area,
            );
        } else if self.loading {
            frame.render_widget(
                Paragraph::new(Span::styled(" Loading HTML document…", theme.muted_style()))
                    .style(modal_style),
                content_area,
            );
        }
        RenderedSessionMeta {
            control_count: 0,
            status_text: None,
        }
    }

    fn render_session_content(
        &mut self,
        frame: &mut Frame,
        content_area: Rect,
        theme: &Theme,
        modal_style: Style,
        html_theme: &HtmlTheme,
        ui: &mut UiState,
    ) -> RenderedSessionMeta {
        let avail_w = if content_area.width > 2 {
            content_area.width.saturating_sub(1)
        } else {
            content_area.width
        };

        let sess = self.session.as_mut().expect("checked session is_some");
        let prev_scroll_y = sess.scroll_y;
        let (total_lines, control_count, graphics, mut visible_lines, sy) = {
            let rendered = sess.render(avail_w.max(12), html_theme, ui.show_hrefs);
            let total_lines = rendered.lines.len();
            let max_scroll_y = total_lines.saturating_sub(content_area.height as usize) as u16;
            let sy = prev_scroll_y.min(max_scroll_y);
            let view_start = sy as usize;
            let view_end = view_start
                .saturating_add(content_area.height as usize)
                .min(total_lines);
            let visible_lines = rendered.lines[view_start..view_end].to_vec();
            let graphics = if rendered.graphics.is_empty() {
                Vec::new()
            } else {
                rendered.graphics.clone()
            };
            (
                total_lines,
                rendered.controls.len(),
                graphics,
                visible_lines,
                sy,
            )
        };
        sess.scroll_y = sy;
        let status_text = sess.last_status.clone();

        let show_scrollbar = total_lines > content_area.height as usize && content_area.width > 2;
        let max_scroll_y = total_lines.saturating_sub(content_area.height as usize) as u16;

        self.last_scroll_y = sy;
        self.last_content_rect =
            Rect::new(content_area.x, content_area.y, avail_w, content_area.height);

        let pixel_skip_rects = if avail_w > 0 && content_area.height > 0 && !graphics.is_empty() {
            self.apply_embedded_graphics(
                &graphics,
                sy as usize,
                content_area.height as usize,
                theme,
                ui,
                &mut visible_lines,
            )
        } else {
            Vec::new()
        };

        if avail_w > 0 && content_area.height > 0 {
            frame.render_widget(
                Paragraph::new(visible_lines).style(modal_style),
                self.last_content_rect,
            );
            for target_rect in pixel_skip_rects {
                mask_pixel_cells(frame.buffer_mut(), target_rect);
            }
        }

        if show_scrollbar {
            let sb_area = Rect::new(
                content_area.right().saturating_sub(1),
                content_area.y,
                1,
                content_area.height,
            );
            let mut sb_state =
                ScrollbarState::new(max_scroll_y.saturating_add(1) as usize).position(sy as usize);
            let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_style(Style::default().fg(theme.accent))
                .track_style(theme.muted_style());
            frame.render_stateful_widget(scrollbar, sb_area, &mut sb_state);
        }

        RenderedSessionMeta {
            control_count,
            status_text,
        }
    }

    fn apply_embedded_graphics(
        &mut self,
        graphics: &[RenderedGraphic],
        view_start: usize,
        view_height: usize,
        theme: &Theme,
        ui: &mut UiState,
        visible_lines: &mut [Line<'static>],
    ) -> Vec<Rect> {
        let avail_w = self.last_content_rect.width;
        let view_end = view_start.saturating_add(view_height);
        let caps = ui.graphics_caps;
        let proto = caps.protocol;
        let bg_rgb = img_preview::color_to_rgb(theme.card_bg, img_preview::DEFAULT_PREVIEW_BG_RGB);
        let mut pixel_skip_rects = Vec::new();
        let mut prev_crops = std::mem::take(&mut self.crop_memo);

        for g in graphics {
            let g_start = g.line_start;
            let g_end = g.line_start.saturating_add(g.line_count);
            if g.line_count == 0 || g_end <= view_start || g_start >= view_end {
                continue;
            }

            let cache_key = (g.node_id.0, avail_w, proto);
            let cache_hit = self
                .graphic_cache
                .get(&cache_key)
                .is_some_and(|(src, _)| Arc::ptr_eq(src, &g.image_bytes));
            if !cache_hit {
                let slot_rows = g.line_count.min(u16::MAX as usize) as u16;
                let fit = FitBox::fit(avail_w, slot_rows);
                let render_caps = TerminalGraphicsCaps {
                    protocol: proto,
                    cell_px: caps.cell_px,
                    cell_px_exact: caps.cell_px_exact,
                };
                if let Ok(rendered_img) = img_preview::decode_and_render_for_protocol(
                    &g.image_bytes,
                    fit,
                    bg_rgb,
                    render_caps,
                ) {
                    // A resize or protocol switch leaves entries of the old size unreachable.
                    self.graphic_cache
                        .retain(|&(_, w, p), _| w == avail_w && p == proto);
                    self.graphic_cache
                        .insert(cache_key, (Arc::clone(&g.image_bytes), rendered_img));
                }
            }

            let Some((_, rendered_img)) = self.graphic_cache.get(&cache_key) else {
                continue;
            };

            let vis_start = g_start.max(view_start);
            let vis_end = g_end.min(view_end);
            if rendered_img.protocol.is_pixel() && rendered_img.pixel_payload.is_some() {
                for line_idx in vis_start..vis_end {
                    if let Some(slot) = visible_lines.get_mut(line_idx - view_start) {
                        *slot = Line::default();
                    }
                }
                let crop_scroll_y = vis_start.saturating_sub(g_start) as u16;
                let vis_rows = vis_end.saturating_sub(vis_start) as u16;
                if vis_rows > 0 && crop_scroll_y < rendered_img.rows {
                    let crop_key = (cache_key, crop_scroll_y, vis_rows);
                    let memo = prev_crops
                        .iter()
                        .position(|(k, _)| *k == crop_key)
                        .filter(|_| cache_hit)
                        .map(|idx| prev_crops.swap_remove(idx).1);
                    if let Some((payload, draw_cols, draw_rows)) = memo.or_else(|| {
                        rendered_img.viewport_pixel_payload(0, crop_scroll_y, avail_w, vis_rows)
                    }) {
                        self.crop_memo
                            .push((crop_key, (Arc::clone(&payload), draw_cols, draw_rows)));
                        let screen_y = self
                            .last_content_rect
                            .y
                            .saturating_add(vis_start.saturating_sub(view_start) as u16);
                        let draw_w = draw_cols.min(avail_w);
                        let draw_h = draw_rows.min(vis_rows);
                        if draw_w > 0 && draw_h > 0 {
                            let target_rect =
                                Rect::new(self.last_content_rect.x, screen_y, draw_w, draw_h);
                            let pending_key = format!(
                                "html:{}:{}x{}:{}#crop:0,{},{},{}",
                                g.node_id.0,
                                avail_w,
                                g.line_count,
                                proto.as_str(),
                                crop_scroll_y,
                                draw_w,
                                draw_h
                            );
                            ui.pending_pixel_graphics.push(PendingPixelGraphic::new(
                                pending_key,
                                target_rect,
                                rendered_img.protocol,
                                Some(payload),
                            ));
                            pixel_skip_rects.push(target_rect);
                        }
                    }
                }
            } else {
                for line_idx in vis_start..vis_end {
                    let row_offset = line_idx - g_start;
                    if let Some(slot) = visible_lines.get_mut(line_idx - view_start) {
                        *slot = rendered_img
                            .lines
                            .get(row_offset)
                            .cloned()
                            .unwrap_or_default();
                    }
                }
            }
        }
        pixel_skip_rects
    }

    fn render_header_bar(
        &mut self,
        frame: &mut Frame,
        hdr: Rect,
        theme: &Theme,
        modal_style: Style,
        meta: &RenderedSessionMeta,
    ) {
        let pill_style = if theme.no_color {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default()
                .bg(theme.chip_bg)
                .fg(theme.chip_fg)
                .add_modifier(Modifier::BOLD)
        };
        let mode_pill = if self.is_raw_mode() {
            "[m: Raw]"
        } else {
            "[m: Rendered]"
        };
        let browser_pill = "[o: Browser]";
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut cx = hdr.x;

        spans.push(Span::styled(" ", modal_style));
        cx = cx.saturating_add(1);

        let mode_w = mode_pill.width() as u16;
        if cx.saturating_add(mode_w) <= hdr.right() {
            self.last_mode_pill_rect = Rect::new(cx, hdr.y, mode_w, 1);
        }
        spans.push(Span::styled(mode_pill, pill_style));
        cx = cx.saturating_add(mode_w);

        spans.push(Span::styled(" ", modal_style));
        cx = cx.saturating_add(1);

        let browser_w = browser_pill.width() as u16;
        if cx.saturating_add(browser_w) <= hdr.right() {
            self.last_browser_pill_rect = Rect::new(cx, hdr.y, browser_w, 1);
        }
        spans.push(Span::styled(browser_pill, pill_style));
        cx = cx.saturating_add(browser_w);

        let meta_text = if self.is_js_active() {
            format!("  JS active · {} control(s)", meta.control_count)
        } else if !self.is_raw_mode() {
            format!("  Static (0 MB JS) · {} control(s)", meta.control_count)
        } else {
            "  Source view".to_string()
        };
        let rem = hdr.right().saturating_sub(cx) as usize;
        if rem > 0 {
            let mut tail = meta_text;
            if let Some(st) = meta.status_text.as_deref().filter(|s| !s.trim().is_empty()) {
                tail.push_str("  ·  ");
                tail.push_str(st);
            }
            spans.push(Span::styled(
                truncate_width(&tail, rem),
                theme.muted_style(),
            ));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)).style(modal_style), hdr);
    }

    fn render_footer_bar(
        &self,
        frame: &mut Frame,
        footer_area: Rect,
        theme: &Theme,
        modal_style: Style,
    ) {
        let footer = if self.is_editing_input() {
            " Typing input · Enter/Esc: Finish editing · Backspace: Delete · Tab: Next control "
        } else {
            " Tab/S-Tab: Focus · Enter/Space/Click: Activate · m: Raw/Rendered · o: Browser · j/k/Wheel: Scroll · Esc/q: Close "
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                truncate_width(footer, footer_area.width as usize),
                theme.muted_style(),
            ))
            .style(modal_style),
            footer_area,
        );
    }
}

fn modal_surface_style(theme: &Theme) -> Style {
    if theme.no_color {
        Style::default()
    } else {
        Style::default().bg(theme.card_bg).fg(theme.fg)
    }
}

fn split_inner_layout(inner: Rect) -> (Option<Rect>, Rect, Rect) {
    if inner.height >= 4 {
        (
            Some(Rect::new(inner.x, inner.y, inner.width, 1)),
            Rect::new(
                inner.x,
                inner.y.saturating_add(1),
                inner.width,
                inner.height.saturating_sub(2),
            ),
            Rect::new(
                inner.x,
                inner.y.saturating_add(inner.height - 1),
                inner.width,
                1,
            ),
        )
    } else {
        (
            None,
            Rect::new(
                inner.x,
                inner.y,
                inner.width,
                inner.height.saturating_sub(1),
            ),
            Rect::new(
                inner.x,
                inner.y.saturating_add(inner.height - 1),
                inner.width,
                1,
            ),
        )
    }
}

/// Converts Atlassian's active [`Theme`] into a matching `bitefoundry_html::HtmlTheme`.
pub fn theme_to_html_theme(theme: &Theme) -> HtmlTheme {
    if theme.no_color {
        return HtmlTheme::no_color();
    }
    HtmlTheme {
        text: theme.fg_primary,
        muted: theme.fg_muted,
        heading: theme.confluence_teal,
        accent: theme.accent,
        link: theme.accent_soft,
        code_fg: theme.code_fg,
        code_bg: theme.code_bg,
        quote_border: theme.border,
        border: theme.border,
        control_fg: theme.chip_fg,
        control_bg: theme.chip_bg,
        focus_fg: if theme.ansi16_only {
            Color::Reset
        } else {
            theme.jira_pill_fg
        },
        focus_bg: if theme.ansi16_only {
            Color::Reset
        } else {
            theme.jira_cobalt
        },
        raw_tag: theme.accent,
        raw_attr: theme.warning,
    }
}
