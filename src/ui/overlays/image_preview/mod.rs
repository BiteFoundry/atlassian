//! Full-screen multi-protocol inline terminal image attachment viewer (`v`).
//! Supports Kitty Graphics, iTerm2 OSC 1337, DEC Sixel, and 24-bit Truecolor Half-Block (`▀`)
//! with prev/next cycling (`[`/`]`, `←`/`→`), zoom/fit (`+`/`-`/`0`/`f`), protocol cycle (`p`),
//! download (`d`), browser open (`o`), and close (`Esc`/`q`/`v`).

mod render;
#[cfg(test)]
mod tests;

pub use bitefoundry_tui_preview::PixelLayerPlacement as PendingPixelGraphic;
use bitefoundry_tui_preview::{clamp_zoom_pct, crop_cache_key, DEFAULT_ZOOM_PCT, ZOOM_STEP_PCT};
use ratatui::layout::Rect;

use crate::{
    img_preview::{
        self, FitBox, RenderedTerminalImage, TerminalGraphicsCaps, TerminalImageProtocol,
    },
    models::AttachmentItem,
    ui::{
        app::AppState,
        keymap::Action,
        overlays::{centered_rect, OverlayOutcome},
    },
};

#[derive(Debug, Clone)]
pub struct ImagePreviewOverlay {
    pub owner_label: String,
    /// Site of the issue or page that owns `items`; attachment ids are only unique per site.
    pub site_id: Option<String>,
    pub items: Vec<AttachmentItem>,
    pub index: usize,
    /// Zoom percentage (`25..=300`, default `100`).
    pub zoom_pct: u16,
    /// Vertical viewport scroll offset (in terminal cell rows) for tall/zoomed images.
    pub scroll_y: u16,
    /// Horizontal viewport scroll offset (in terminal cell columns) for zoomed images.
    pub scroll_x: u16,
    /// Whether fit-to-modal mode (`100%`) is active; `f` toggles between Fit (`100%`) and Zoom (`150%`).
    pub fit_to_window: bool,
    /// Active graphics protocol for this preview overlay (`p` cycles Kitty -> iTerm2 -> Sixel -> Halfblock).
    pub protocol: TerminalImageProtocol,
    /// Whether the user manually cycled the protocol in this overlay session.
    pub protocol_overridden: bool,
    /// Probed terminal cell pixel dimensions `(cell_w, cell_h)` used for aspect-preserving pixel scaling.
    pub cell_px: (u16, u16),
    /// Whether `cell_px` came from an exact terminal/env measurement rather than a fallback estimate.
    pub cell_px_exact: bool,
    /// Currently painted pixel graphic `(cache_key, rect, protocol)` synchronized by `tui.rs`.
    pub active_pixel_graphic: Option<(String, Rect, TerminalImageProtocol)>,
    pub error: Option<String>,
}

impl ImagePreviewOverlay {
    pub fn from_attachments(
        owner_label: impl Into<String>,
        attachments: &[AttachmentItem],
        preferred_idx: Option<usize>,
    ) -> Option<Self> {
        let mut items = Vec::new();
        let mut start = 0usize;
        for (raw_idx, att) in attachments.iter().enumerate() {
            if img_preview::is_image_attachment(&att.mime_type, &att.filename) {
                if preferred_idx == Some(raw_idx) {
                    start = items.len();
                }
                items.push(att.clone());
            }
        }
        if items.is_empty() {
            return None;
        }
        let caps = img_preview::detect_graphics_caps_auto();
        Some(Self {
            owner_label: owner_label.into(),
            site_id: None,
            items,
            index: start,
            zoom_pct: DEFAULT_ZOOM_PCT,
            scroll_y: 0,
            scroll_x: 0,
            fit_to_window: true,
            protocol: caps.protocol,
            protocol_overridden: false,
            cell_px: caps.cell_px,
            cell_px_exact: caps.cell_px_exact,
            active_pixel_graphic: None,
            error: None,
        })
    }

    pub fn with_graphics_caps(mut self, caps: TerminalGraphicsCaps) -> Self {
        self.apply_graphics_caps(caps);
        self
    }

    /// Applies startup-probed graphics capabilities if the user has not manually cycled protocol yet.
    pub fn apply_graphics_caps(&mut self, caps: TerminalGraphicsCaps) {
        self.cell_px = caps.cell_px;
        self.cell_px_exact = caps.cell_px_exact;
        if !self.protocol_overridden {
            self.protocol = caps.protocol;
        }
    }

    /// Returns the effective [`TerminalGraphicsCaps`] for rendering the current preview frame.
    pub fn graphics_caps(&self) -> TerminalGraphicsCaps {
        TerminalGraphicsCaps {
            protocol: self.protocol,
            cell_px: self.cell_px,
            cell_px_exact: self.cell_px_exact,
        }
    }

    pub fn current(&self) -> Option<&AttachmentItem> {
        self.items.get(self.index)
    }

    pub fn modal_rect(area: Rect) -> Rect {
        centered_rect(
            area,
            area.width.saturating_sub(4).max(20).min(area.width),
            area.height.saturating_sub(2).max(10).min(area.height),
        )
    }

    /// Splits the modal interior into `(optional_header_bar, image_canvas_area, footer_bar)`.
    pub fn content_areas(area: Rect) -> (Option<Rect>, Rect, Rect) {
        let rect = Self::modal_rect(area);
        let inner = Rect::new(
            rect.x.saturating_add(1),
            rect.y.saturating_add(1),
            rect.width.saturating_sub(2),
            rect.height.saturating_sub(2),
        );
        if inner.width == 0 || inner.height < 2 {
            return (None, Rect::default(), Rect::default());
        }
        if inner.height >= 4 {
            let header = Rect::new(inner.x, inner.y, inner.width, 1);
            let img_area = Rect::new(
                inner.x,
                inner.y.saturating_add(1),
                inner.width,
                inner.height.saturating_sub(2),
            );
            let footer = Rect::new(
                inner.x,
                inner.y.saturating_add(inner.height - 1),
                inner.width,
                1,
            );
            (Some(header), img_area, footer)
        } else {
            let img_area = Rect::new(
                inner.x,
                inner.y,
                inner.width,
                inner.height.saturating_sub(1),
            );
            let footer = Rect::new(
                inner.x,
                inner.y.saturating_add(inner.height - 1),
                inner.width,
                1,
            );
            (None, img_area, footer)
        }
    }

    /// Returns the modal's actual inner image canvas dimensions `(view_cols, view_rows)`.
    pub fn viewport_dimensions(term_width: u16, term_height: u16) -> (u16, u16) {
        let area = Rect::new(0, 0, term_width.max(24), term_height.max(12));
        let (_, img_area, _) = Self::content_areas(area);
        (img_area.width.max(1), img_area.height.max(1))
    }

    /// Builds the explicit [`FitBox`] sizing contract for the current terminal size and zoom level.
    pub fn fit_box(&self, term_width: u16, term_height: u16) -> FitBox {
        let (view_cols, view_rows) = Self::viewport_dimensions(term_width, term_height);
        FitBox::scrollable(view_cols, view_rows, self.zoom_pct)
    }

    /// Builds the viewport-, zoom-, cell-pixel-, and protocol-scoped cache key for `att`.
    pub fn preview_image_cache_key(
        &self,
        att: &AttachmentItem,
        term_width: u16,
        term_height: u16,
    ) -> String {
        let fit = self.fit_box(term_width, term_height);
        let cache_id = self.cache_id(att);
        img_preview::preview_cache_key(
            &cache_id,
            fit.view_cols,
            fit.view_rows,
            fit.zoom_pct,
            self.cell_px,
            self.protocol,
        )
    }

    pub fn next_image(&mut self) {
        if !self.items.is_empty() {
            self.index = (self.index + 1) % self.items.len();
            self.scroll_y = 0;
            self.scroll_x = 0;
            self.error = None;
        }
    }

    pub fn prev_image(&mut self) {
        if !self.items.is_empty() {
            self.index = (self.index + self.items.len() - 1) % self.items.len();
            self.scroll_y = 0;
            self.scroll_x = 0;
            self.error = None;
        }
    }

    pub fn zoom_in(&mut self) {
        self.zoom_pct = clamp_zoom_pct(self.zoom_pct.saturating_add(ZOOM_STEP_PCT));
        self.fit_to_window = self.zoom_pct == DEFAULT_ZOOM_PCT;
    }

    pub fn zoom_out(&mut self) {
        self.zoom_pct = clamp_zoom_pct(self.zoom_pct.saturating_sub(ZOOM_STEP_PCT));
        self.scroll_y = 0;
        self.scroll_x = 0;
        self.fit_to_window = self.zoom_pct == DEFAULT_ZOOM_PCT;
    }

    pub fn reset_zoom(&mut self) {
        self.zoom_pct = DEFAULT_ZOOM_PCT;
        self.scroll_y = 0;
        self.scroll_x = 0;
        self.fit_to_window = true;
    }

    /// Toggles between Fit-to-Window (`100%`) and Zoomed (`150%`).
    pub fn toggle_zoom_fit(&mut self) {
        if self.fit_to_window && self.zoom_pct == DEFAULT_ZOOM_PCT {
            self.zoom_pct = 150;
            self.fit_to_window = false;
        } else {
            self.reset_zoom();
        }
    }

    /// Cycles the active terminal graphics protocol (`Kitty -> iTerm2 -> Sixel -> Halfblock -> Kitty`).
    pub fn cycle_protocol(&mut self) -> TerminalImageProtocol {
        self.protocol = self.protocol.next_manual();
        self.protocol_overridden = true;
        self.scroll_y = 0;
        self.scroll_x = 0;
        self.error = None;
        self.protocol
    }

    /// Cache identity of `att`: the attachment id, qualified by site when the owner's site is known.
    pub fn cache_id(&self, att: &AttachmentItem) -> String {
        match self
            .site_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(site) => format!("{}/{}", site.to_ascii_lowercase(), att.id),
            None => att.id.clone(),
        }
    }

    /// Resolves the protocol-aware cache key and cached rendered image for the current attachment.
    pub fn lookup_cached<'a>(
        &self,
        area: Rect,
        app: &'a AppState,
    ) -> Option<(String, &'a RenderedTerminalImage)> {
        let cur = self.current()?;
        let proto_key = self.preview_image_cache_key(cur, area.width, area.height);
        if self.protocol.is_pixel() {
            return app
                .pixel_image_cache
                .get(&proto_key)
                .map(|image| (proto_key, image));
        }
        app.image_cache
            .get(&proto_key)
            .map(|rendered| (proto_key, rendered))
    }

    /// Computes viewport geometry `(avail_w, avail_h, show_scrollbar, max_scroll_x, max_scroll_y)` for a rendered image.
    pub(super) fn viewport_layout(
        &self,
        img_area: Rect,
        rendered: &RenderedTerminalImage,
    ) -> (u16, u16, bool, u16, u16) {
        let is_pixel = rendered.protocol.is_pixel() && rendered.pixel_payload.is_some();
        let total_rows = if is_pixel {
            rendered.rows
        } else {
            rendered.lines.len() as u16
        };
        let total_cols = rendered.cols;
        let avail_h =
            if is_pixel && !self.cell_px_exact && rendered.protocol == TerminalImageProtocol::Sixel
            {
                img_area.height.saturating_sub(1).max(1)
            } else {
                img_area.height
            };
        let show_scrollbar = total_rows > avail_h && img_area.width > 2;
        let avail_w = if show_scrollbar {
            img_area.width.saturating_sub(1)
        } else {
            img_area.width
        };
        let max_scroll_y = total_rows.saturating_sub(avail_h);
        let max_scroll_x = total_cols.saturating_sub(avail_w);
        (avail_w, avail_h, show_scrollbar, max_scroll_x, max_scroll_y)
    }

    /// Computes the synchronized pixel placement descriptor if the active protocol is pixel-based and cached.
    pub fn pending_pixel_graphic(&self, area: Rect, app: &AppState) -> Option<PendingPixelGraphic> {
        if !self.protocol.is_pixel() {
            return None;
        }
        let (cache_key, rendered) = self.lookup_cached(area, app)?;
        if !rendered.protocol.is_pixel() || rendered.pixel_payload.is_none() {
            return None;
        }
        let (_, img_area, _) = Self::content_areas(area);
        if img_area.width == 0 || img_area.height == 0 {
            return None;
        }
        let (avail_w, avail_h, _, max_scroll_x, max_scroll_y) =
            self.viewport_layout(img_area, rendered);
        let sx = self.scroll_x.min(max_scroll_x);
        let sy = self.scroll_y.min(max_scroll_y);
        let draw_w = rendered.cols.saturating_sub(sx).min(avail_w);
        let draw_h = rendered.rows.saturating_sub(sy).min(avail_h);
        if draw_w == 0 || draw_h == 0 {
            return None;
        }
        let x_pad = avail_w.saturating_sub(draw_w) / 2;
        let y_pad = avail_h.saturating_sub(draw_h) / 2;
        let rect = Rect::new(
            img_area.x.saturating_add(x_pad),
            img_area.y.saturating_add(y_pad),
            draw_w,
            draw_h,
        );
        let effective_key = crop_cache_key(
            &cache_key,
            sx,
            sy,
            avail_w,
            avail_h,
            rendered.cols,
            rendered.rows,
        );
        Some(PendingPixelGraphic::new(
            effective_key,
            rect,
            rendered.protocol,
            None,
        ))
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        match action {
            Action::CloseOverlay
            | Action::OpenImagePreview
            | Action::Input('q')
            | Action::Input('v')
            | Action::Quit => OverlayOutcome::Close,
            Action::MoveUp | Action::Input('k') => {
                self.scroll_y = self.scroll_y.saturating_sub(2);
                OverlayOutcome::Handled
            }
            Action::MoveDown | Action::Input('j') => {
                self.scroll_y = self.scroll_y.saturating_add(2);
                OverlayOutcome::Handled
            }
            Action::PageUp => {
                self.scroll_y = self.scroll_y.saturating_sub(10);
                OverlayOutcome::Handled
            }
            Action::PageDown => {
                self.scroll_y = self.scroll_y.saturating_add(10);
                OverlayOutcome::Handled
            }
            Action::ScrollUp => {
                self.scroll_y = self.scroll_y.saturating_sub(3);
                OverlayOutcome::Handled
            }
            Action::ScrollDown => {
                self.scroll_y = self.scroll_y.saturating_add(3);
                OverlayOutcome::Handled
            }
            Action::MouseScrollHoriz { delta, .. } => {
                let step = (delta.unsigned_abs() as u16).saturating_mul(4).max(4);
                if *delta < 0 {
                    self.scroll_x = self.scroll_x.saturating_sub(step);
                } else if *delta > 0 {
                    self.scroll_x = self.scroll_x.saturating_add(step);
                }
                OverlayOutcome::Handled
            }
            Action::GoTop | Action::CursorHome | Action::Input('g') => {
                self.scroll_y = 0;
                self.scroll_x = 0;
                OverlayOutcome::Handled
            }
            Action::GoBottom | Action::CursorEnd | Action::Input('G') => {
                self.scroll_y = u16::MAX;
                OverlayOutcome::Handled
            }
            Action::Input('h') | Action::CursorLeft => {
                self.scroll_x = self.scroll_x.saturating_sub(4);
                OverlayOutcome::Handled
            }
            Action::Input('l') | Action::CursorRight => {
                self.scroll_x = self.scroll_x.saturating_add(4);
                OverlayOutcome::Handled
            }
            Action::Input('[') | Action::MoveLeft => {
                self.prev_image();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input(']') | Action::MoveRight => {
                self.next_image();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input('+') | Action::Input('=') => {
                self.zoom_in();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input('-') => {
                self.zoom_out();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input('0') => {
                self.reset_zoom();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input('f') | Action::Input('F') => {
                self.toggle_zoom_fit();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input('p') | Action::Input('P') | Action::CycleImageProtocol => {
                self.cycle_protocol();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input('d') | Action::Input('D') | Action::DownloadAttachment => {
                OverlayOutcome::Dispatch(Action::DownloadPreviewImage)
            }
            Action::Input('o') | Action::Input('O') | Action::OpenInBrowser => {
                OverlayOutcome::Dispatch(Action::OpenInBrowser)
            }
            Action::LoadPreviewImage => OverlayOutcome::Dispatch(Action::LoadPreviewImage),
            _ => OverlayOutcome::Handled,
        }
    }
}
