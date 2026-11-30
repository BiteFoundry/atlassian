//! Async terminal pixel-image fetch/decode cache and overlay Z-order guard for the TUI shell.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    io::{BufWriter, Stdout, Write},
    sync::Arc,
};

use bitefoundry_media::pixel_layer::{
    clamp_pixel_rect_above_status, erase_pixel_plan, flush_kitty_cleanup_if_used, parse_pixel_key,
    PixelLayerTracker,
};
use bitefoundry_tui_chrome::SafeCursorBackend;
use ratatui::{backend::CrosstermBackend, layout::Rect, Terminal};
use tokio::sync::mpsc;

use crate::{
    img_preview::{
        self, ActivePixelGraphic, RenderedTerminalImage, TerminalGraphicsCaps,
        TerminalImageProtocol, DEFAULT_MAX_IMAGE_CACHE_ENTRIES, MAX_IMAGE_CACHE_BYTES,
    },
    ui::{
        self,
        app::{AppState, UiMsg, UiState},
        overlays::{image_preview::PendingPixelGraphic, Overlay},
    },
};

const MAX_RAW_IMAGE_CACHE_BYTES: usize = 16 * 1024 * 1024;
const MAX_RAW_IMAGE_CACHE_ENTRIES: usize = 32;

type FetchedImageBytes = (Option<Arc<[u8]>>, Result<Arc<[u8]>, String>);

pub(super) struct PixelDecodeMsg {
    pub(super) cache_key: String,
    pub(super) att_id: String,
    pub(super) raw_bytes: Option<Arc<[u8]>>,
    pub(super) rendered: std::result::Result<RenderedTerminalImage, String>,
}

/// Overlay Z-order guard: blocks inline pixel graphics whenever any modal overlay is active,
/// allows `ImagePreview` modal graphics when it is the topmost overlay, and allows `HtmlPreview`
/// inline graphics (`html:*`) when `HtmlPreview` is the topmost overlay.
pub(super) fn pixel_graphics_allowed_for_overlays(overlays: &[Overlay], cache_key: &str) -> bool {
    if overlays.is_empty() {
        true
    } else if matches!(overlays.last(), Some(Overlay::ImagePreview(_))) {
        !cache_key.starts_with("inline:") && !cache_key.starts_with("html:")
    } else if matches!(overlays.last(), Some(Overlay::HtmlPreview(_))) {
        cache_key.starts_with("html:")
    } else {
        false
    }
}

pub(super) fn theme_preview_bg_rgb(theme: &ui::theme::Theme) -> (u8, u8, u8) {
    img_preview::color_to_rgb(theme.bg_elevated, img_preview::DEFAULT_PREVIEW_BG_RGB)
}

pub(super) fn current_pending_pixel_graphic(
    frame_area: Rect,
    app: &AppState,
    ui: &UiState,
) -> Option<PendingPixelGraphic> {
    let Some(Overlay::ImagePreview(ov)) = ui.overlays.last() else {
        return None;
    };
    ov.pending_pixel_graphic(frame_area, app)
}

pub(super) fn resolve_pixel_payload<'a>(
    cache_key: &str,
    app: &'a AppState,
) -> Option<Cow<'a, str>> {
    let parsed = parse_pixel_key(cache_key);
    let rendered = app.pixel_image_cache.get(parsed.base_key)?;
    if !rendered.protocol.is_pixel() {
        return None;
    }
    if let Some((sx, sy, vw, vh)) = parsed.crop {
        rendered
            .viewport_pixel_payload(sx, sy, vw, vh)
            .map(|(p, _, _)| Cow::Owned(p))
            .or_else(|| {
                if rendered.cols <= vw && rendered.rows <= vh {
                    rendered.pixel_payload.as_deref().map(Cow::Borrowed)
                } else {
                    None
                }
            })
    } else {
        rendered.pixel_payload.as_deref().map(Cow::Borrowed)
    }
}

pub(super) fn build_desired_pixels(
    frame_area: Rect,
    app: &AppState,
    ui: &mut UiState,
) -> (Vec<ActivePixelGraphic>, Vec<Option<String>>) {
    let pending_list: Vec<PendingPixelGraphic> = if !ui.pending_pixel_graphics.is_empty() {
        std::mem::take(&mut ui.pending_pixel_graphics)
    } else if let Some(pg) = current_pending_pixel_graphic(frame_area, app, ui) {
        vec![pg]
    } else {
        Vec::new()
    };

    let mut desired = Vec::with_capacity(pending_list.len());
    let mut inline_payloads = Vec::with_capacity(pending_list.len());
    for pg in pending_list {
        if !pixel_graphics_allowed_for_overlays(&ui.overlays, &pg.cache_key) {
            continue;
        }
        let Some(clamped) = clamp_pixel_rect_above_status(pg.rect, ui.term_width, ui.term_height)
        else {
            continue;
        };
        let (cols, rows, payload_len) = if let Some(ref p) = pg.payload {
            (clamped.width, clamped.height, p.len())
        } else {
            let parsed = parse_pixel_key(&pg.cache_key);
            let Some(r) = app.pixel_image_cache.get(parsed.base_key) else {
                continue;
            };
            if !r.protocol.is_pixel() || r.pixel_payload.is_none() {
                continue;
            }
            let (raw_c, raw_r) = parsed
                .crop
                .map(|(_, _, vw, vh)| (vw.min(r.cols), vh.min(r.rows)))
                .unwrap_or((r.cols, r.rows));
            (
                raw_c.min(clamped.width),
                raw_r.min(clamped.height),
                r.pixel_payload.as_ref().map_or(0, String::len),
            )
        };
        if cols == 0 || rows == 0 {
            continue;
        }
        let rect = Rect::new(clamped.x, clamped.y, cols, rows);
        desired.push(ActivePixelGraphic {
            cache_key: pg.cache_key,
            rect,
            protocol: pg.protocol,
            cols,
            rows,
            payload_len,
        });
        inline_payloads.push(pg.payload);
    }
    (desired, inline_payloads)
}

/// Manages startup-probed terminal graphics capabilities, the 8 MiB decoded image cache
/// (stored once in `AppState::pixel_image_cache`), raw attachment byte reuse across
/// protocol/zoom toggles, and synchronized pixel placement state.
pub(super) struct PixelPreviewRuntime {
    pub(super) graphics_caps: TerminalGraphicsCaps,
    decoded_order: VecDeque<(String, usize)>,
    decoded_bytes: usize,
    pub(super) raw_cache: HashMap<String, Arc<[u8]>>,
    raw_order: VecDeque<String>,
    raw_bytes: usize,
    in_flight: HashSet<String>,
    active_pixel_graphic: Option<(String, Rect, TerminalImageProtocol)>,
    pixel_tx: mpsc::UnboundedSender<PixelDecodeMsg>,
    pub(super) pixel_rx: mpsc::UnboundedReceiver<PixelDecodeMsg>,
}

impl PixelPreviewRuntime {
    pub(super) fn new(graphics_caps: TerminalGraphicsCaps) -> Self {
        let (pixel_tx, pixel_rx) = mpsc::unbounded_channel();
        Self {
            graphics_caps,
            decoded_order: VecDeque::new(),
            decoded_bytes: 0,
            raw_cache: HashMap::new(),
            raw_order: VecDeque::new(),
            raw_bytes: 0,
            in_flight: HashSet::new(),
            active_pixel_graphic: None,
            pixel_tx,
            pixel_rx,
        }
    }

    fn insert_raw_bytes(&mut self, att_id: String, bytes: Arc<[u8]>) {
        let entry_bytes = bytes.len();
        if entry_bytes > MAX_RAW_IMAGE_CACHE_BYTES {
            return;
        }
        if let Some(prev) = self.raw_cache.remove(&att_id) {
            self.raw_bytes = self.raw_bytes.saturating_sub(prev.len());
            self.raw_order.retain(|k| k != &att_id);
        }
        self.raw_cache.insert(att_id.clone(), bytes);
        self.raw_order.push_back(att_id);
        self.raw_bytes = self.raw_bytes.saturating_add(entry_bytes);

        while self.raw_order.len() > MAX_RAW_IMAGE_CACHE_ENTRIES
            || (self.raw_bytes > MAX_RAW_IMAGE_CACHE_BYTES && self.raw_order.len() > 1)
        {
            let Some(evicted) = self.raw_order.pop_front() else {
                break;
            };
            if let Some(removed) = self.raw_cache.remove(&evicted) {
                self.raw_bytes = self.raw_bytes.saturating_sub(removed.len());
            }
        }
    }

    pub(super) fn sync_overlay_state(&mut self, app: &mut AppState, ui: &mut UiState) {
        let Some(Overlay::ImagePreview(ov)) = ui.overlays.last_mut() else {
            return;
        };
        ov.apply_graphics_caps(self.graphics_caps);
        ov.active_pixel_graphic = self.active_pixel_graphic.clone();

        let Some(att) = ov.current().cloned() else {
            return;
        };
        if !ov.protocol.is_pixel() {
            return;
        }

        let fit = ov.fit_box(ui.term_width, ui.term_height);
        let att_id = ov.cache_id(&att);
        let cache_key = ov.preview_image_cache_key(&att, ui.term_width, ui.term_height);

        if app.pixel_image_cache.contains_key(&cache_key)
            || self.in_flight.contains(&cache_key)
            || tokio::runtime::Handle::try_current().is_err()
        {
            return;
        }

        self.in_flight.insert(cache_key.clone());
        let cached_raw = self.raw_cache.get(&att_id).cloned();
        let (_, client) = app.site_id_and_client_for(ov.site_id.as_deref());
        let tx = self.pixel_tx.clone();
        let ui_tx = app.ui_tx.clone();
        let caps = ov.graphics_caps();
        let bg_rgb = theme_preview_bg_rgb(&ui.theme);

        tokio::spawn(async move {
            let (raw_opt, bytes_res): FetchedImageBytes = if let Some(raw) = cached_raw {
                (None, Ok(raw))
            } else {
                match client.fetch_attachment_bytes(&att).await {
                    Ok(b) => {
                        let arc: Arc<[u8]> = Arc::from(b);
                        (Some(arc.clone()), Ok(arc))
                    }
                    Err(err) => (None, Err(err.to_string())),
                }
            };

            if let Ok(ref bytes) = bytes_res {
                let mime = (!att.mime_type.trim().is_empty()).then_some(att.mime_type.as_str());
                let fname = (!att.filename.trim().is_empty()).then_some(att.filename.as_str());
                if bitefoundry_html::sniff_content_kind(mime, fname, Some(bytes))
                    == bitefoundry_html::ContentKind::Html
                {
                    let html = String::from_utf8_lossy(bytes).into_owned();
                    let _ = ui_tx.send(UiMsg::PreviewImageSniffedAsHtml {
                        title: att.filename.clone(),
                        source_url: att.content_url.clone(),
                        html,
                    });
                    return;
                }
            }

            let rendered = match bytes_res {
                Ok(bytes) => tokio::task::spawn_blocking(move || {
                    img_preview::decode_and_render_for_protocol(&bytes, fit, bg_rgb, caps)
                        .map_err(|e| e.to_string())
                })
                .await
                .unwrap_or_else(|e| Err(format!("Image decode task failed: {e}"))),
                Err(err) => Err(err),
            };

            let _ = tx.send(PixelDecodeMsg {
                cache_key,
                att_id,
                raw_bytes: raw_opt,
                rendered,
            });
        });
    }

    pub(super) fn handle_pixel_msg(
        &mut self,
        app: &mut AppState,
        ui: &mut UiState,
        msg: PixelDecodeMsg,
    ) {
        self.in_flight.remove(&msg.cache_key);
        if let Some(raw) = msg.raw_bytes {
            self.insert_raw_bytes(msg.att_id, raw);
        }
        match msg.rendered {
            Ok(img) => {
                let entry_bytes = img.approx_heap_bytes().max(64);
                if let Some(prev) = app.pixel_image_cache.remove(&msg.cache_key) {
                    self.decoded_bytes = self
                        .decoded_bytes
                        .saturating_sub(prev.approx_heap_bytes().max(64));
                    self.decoded_order.retain(|(k, _)| k != &msg.cache_key);
                }
                self.decoded_order
                    .push_back((msg.cache_key.clone(), entry_bytes));
                self.decoded_bytes = self.decoded_bytes.saturating_add(entry_bytes);
                app.pixel_image_cache.insert(msg.cache_key, img);

                while self.decoded_order.len() > DEFAULT_MAX_IMAGE_CACHE_ENTRIES
                    || (self.decoded_bytes > MAX_IMAGE_CACHE_BYTES && self.decoded_order.len() > 1)
                {
                    let Some((old_key, old_bytes)) = self.decoded_order.pop_front() else {
                        break;
                    };
                    self.decoded_bytes = self.decoded_bytes.saturating_sub(old_bytes);
                    app.pixel_image_cache.remove(&old_key);
                }
            }
            Err(err) => {
                if let Some(Overlay::ImagePreview(ov)) = ui.overlays.last_mut() {
                    ov.error = Some(err);
                }
            }
        }
    }

    pub(super) fn set_active_pixel_graphic(
        &mut self,
        ui: &mut UiState,
        active: Option<(String, Rect, TerminalImageProtocol)>,
    ) {
        self.active_pixel_graphic = active.clone();
        if let Some(Overlay::ImagePreview(ov)) = ui.overlays.last_mut() {
            ov.active_pixel_graphic = active;
        }
    }

    pub(super) fn clear_graphics_before_suspend(
        &mut self,
        terminal: &mut Terminal<SafeCursorBackend<CrosstermBackend<BufWriter<Stdout>>>>,
        ui: &mut UiState,
        pixel_tracker: &mut PixelLayerTracker,
    ) {
        let term_size = (ui.term_width, ui.term_height);
        let plan = pixel_tracker.plan_transition(&[], term_size);
        let writer = terminal.backend_mut().inner_mut();
        let _ = erase_pixel_plan(writer, &plan, term_size);
        let _ = flush_kitty_cleanup_if_used(writer, pixel_tracker.was_kitty_used());
        let _ = writer.flush();
        pixel_tracker.clear();
        self.set_active_pixel_graphic(ui, None);
    }
}
