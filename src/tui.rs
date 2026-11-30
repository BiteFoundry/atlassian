//! Native-grade Atlassian TUI entry shell (`jira` / `confluence` / `conf`):
//! terminal raw mode, mouse capture, keyboard enhancement, synchronized pixel graphics overlay loop,
//! event coalescing, and external editor handoff.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    io::{self, BufWriter, Stdout, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use bitefoundry_tui_chrome::{
    coalesce_pushed_event, earliest_deadline, is_safe_terminal_area, restore_terminal_best_effort,
    EventReader, FramePacer, SyncGuard, BATCH_EVENT_CAP, BATCH_TIME_CAP,
};
#[cfg(not(windows))]
use ratatui::crossterm::event::EnableBracketedPaste;
use ratatui::crossterm::{
    cursor::MoveTo,
    event::{
        DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture,
        Event as CrosstermEvent, KeyboardEnhancementFlags, MouseEvent, MouseEventKind,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute, queue,
    terminal::{enable_raw_mode, supports_keyboard_enhancement, EnterAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    buffer::{Buffer, CellDiffOption},
    layout::{Position, Rect},
    Terminal,
};
use tokio::sync::mpsc;
use unicode_width::UnicodeWidthStr;

use crate::{
    atlassian::AtlassianClient,
    auth::AuthManager,
    config::{AppConfig, Persona},
    img_preview::{
        self, ActivePixelGraphic, ImageProtocolPreference, RenderedTerminalImage,
        TerminalGraphicsCaps, TerminalImageProtocol, DEFAULT_MAX_IMAGE_CACHE_ENTRIES,
        MAX_IMAGE_CACHE_BYTES,
    },
    models::CoreEvent,
    storage::Storage,
    sync::{self, SyncCommand},
    ui::{
        self, action,
        app::{AppState, ExternalEditorTarget, UiMsg, UiState},
        event,
        keymap::Action,
        overlays::{image_preview::PendingPixelGraphic, Overlay},
        text_edit,
    },
};

const SPINNER_TICK_INTERVAL: Duration = Duration::from_millis(120);
const MAX_RAW_IMAGE_CACHE_BYTES: usize = 16 * 1024 * 1024;
const MAX_RAW_IMAGE_CACHE_ENTRIES: usize = 32;

static KITTY_USED_GLOBAL: AtomicBool = AtomicBool::new(false);

/// VT DECSET / DECRST sequences from `bitefoundry-tui-mouse` (Any-Event hover `?1003h` + SGR `?1006h`).
pub(crate) fn write_vt_mouse_enable(w: &mut impl io::Write) -> io::Result<()> {
    bitefoundry_tui_mouse::write_enable_mouse_any(w)
}

pub(crate) fn write_vt_mouse_disable(w: &mut impl io::Write) -> io::Result<()> {
    bitefoundry_tui_mouse::write_disable_mouse(w)
}

#[cfg(windows)]
mod win_console {
    use std::ptr::null_mut;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE_VALUE: isize = -1;
    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;

    const ENABLE_WINDOW_INPUT: u32 = 0x0008;
    const ENABLE_MOUSE_INPUT: u32 = 0x0010;
    const ENABLE_QUICK_EDIT_MODE: u32 = 0x0040;
    pub const ENABLE_EXTENDED_FLAGS: u32 = 0x0080;

    /// Raw-mode + ConPTY mouse capture console input mode (`0x0098`):
    /// enables `ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS`,
    /// explicitly clearing `ENABLE_QUICK_EDIT_MODE`, `ENABLE_VIRTUAL_TERMINAL_INPUT`,
    /// `ENABLE_LINE_INPUT`, `ENABLE_ECHO_INPUT`, and `ENABLE_PROCESSED_INPUT`.
    pub const TUI_MOUSE_CAPTURE_MODE: u32 =
        ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS;

    /// Raw-mode + native ConPTY QuickEdit console input mode (`0x00C8`) used when mouse capture
    /// is toggled OFF (`Alt+M`): restores `ENABLE_QUICK_EDIT_MODE` and clears `ENABLE_MOUSE_INPUT`
    /// while preserving raw keyboard delivery so `Alt+M` can re-enable capture cleanly.
    pub const TUI_QUICK_EDIT_MODE: u32 =
        ENABLE_WINDOW_INPUT | ENABLE_QUICK_EDIT_MODE | ENABLE_EXTENDED_FLAGS;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut std::ffi::c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: isize,
        ) -> isize;
        fn CloseHandle(h_object: isize) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> isize;
        fn GetConsoleMode(h_console_handle: isize, lp_mode: *mut u32) -> i32;
        fn SetConsoleMode(h_console_handle: isize, dw_mode: u32) -> i32;
    }

    fn with_conin_handle<T>(f: impl FnOnce(isize) -> Option<T>) -> Option<T> {
        const CONIN_WIDE: [u16; 7] = [
            b'C' as u16,
            b'O' as u16,
            b'N' as u16,
            b'I' as u16,
            b'N' as u16,
            b'$' as u16,
            0,
        ];
        let conin = unsafe {
            CreateFileW(
                CONIN_WIDE.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null_mut(),
                OPEN_EXISTING,
                0,
                0,
            )
        };
        if conin != 0 && conin != INVALID_HANDLE_VALUE {
            let res = f(conin);
            unsafe {
                CloseHandle(conin);
            }
            return res;
        }
        let std_in = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if std_in != 0 && std_in != INVALID_HANDLE_VALUE {
            f(std_in)
        } else {
            None
        }
    }

    pub fn snapshot_console_mode() -> Option<u32> {
        with_conin_handle(|h| {
            let mut mode = 0u32;
            if unsafe { GetConsoleMode(h, &mut mode) } != 0 {
                Some(mode)
            } else {
                None
            }
        })
    }

    pub fn enforce_windows_mouse_capture() {
        let _ = with_conin_handle(|h| {
            unsafe {
                SetConsoleMode(h, TUI_MOUSE_CAPTURE_MODE);
            }
            Some(())
        });
    }

    pub fn enable_windows_quick_edit() {
        let _ = with_conin_handle(|h| {
            unsafe {
                SetConsoleMode(h, TUI_QUICK_EDIT_MODE);
            }
            Some(())
        });
    }

    pub fn restore_console_mode(orig_mode: Option<u32>) {
        if let Some(mode) = orig_mode {
            let _ = with_conin_handle(|h| {
                unsafe {
                    SetConsoleMode(h, mode | ENABLE_EXTENDED_FLAGS);
                }
                Some(())
            });
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PixelReconcilePlan {
    erase_and_redraw: bool,
    delete_kitty: bool,
    erase_rects: Vec<Rect>,
    emit_desired: bool,
}

#[derive(Debug, Default)]
struct PixelLayerTracker {
    active: Vec<ActivePixelGraphic>,
    last_term_size: (u16, u16),
}

impl PixelLayerTracker {
    fn plan_transition(
        &self,
        desired: &[ActivePixelGraphic],
        term_size: (u16, u16),
        kitty_used: bool,
    ) -> PixelReconcilePlan {
        let term_resized = self.last_term_size != term_size;
        if self.active == desired && !term_resized {
            return PixelReconcilePlan {
                erase_and_redraw: false,
                delete_kitty: false,
                erase_rects: Vec::new(),
                emit_desired: false,
            };
        }

        // Avoid full `terminal.clear()` flicker when only the `#crop:...` viewport changed
        // on the exact same rect, cell size, and base image for Sixel.
        let sixel_crop_only_update = !term_resized
            && self.active.len() == 1
            && desired.len() == 1
            && self.active[0].protocol == TerminalImageProtocol::Sixel
            && desired[0].protocol == TerminalImageProtocol::Sixel
            && self.active[0].rect == desired[0].rect
            && self.active[0].cols == desired[0].cols
            && self.active[0].rows == desired[0].rows
            && parse_pixel_key(&self.active[0].cache_key).0
                == parse_pixel_key(&desired[0].cache_key).0;

        if sixel_crop_only_update {
            return PixelReconcilePlan {
                erase_and_redraw: false,
                delete_kitty: false,
                erase_rects: Vec::new(),
                emit_desired: true,
            };
        }

        let had_active = !self.active.is_empty();
        let delete_kitty = had_active
            && (kitty_used
                || self
                    .active
                    .iter()
                    .any(|g| g.protocol == TerminalImageProtocol::Kitty));
        let erase_rects = self
            .active
            .iter()
            .map(|prev| {
                Rect::new(
                    prev.rect.x,
                    prev.rect.y,
                    prev.rect.width.max(prev.cols),
                    prev.rect.height.max(prev.rows),
                )
            })
            .collect();

        PixelReconcilePlan {
            erase_and_redraw: had_active,
            delete_kitty,
            erase_rects,
            emit_desired: !desired.is_empty(),
        }
    }

    fn commit(&mut self, desired: Vec<ActivePixelGraphic>, term_size: (u16, u16)) {
        self.active = desired;
        self.last_term_size = term_size;
    }

    fn clear(&mut self) {
        self.active.clear();
    }
}

/// Overlay Z-order guard: blocks inline pixel graphics whenever any modal overlay is active,
/// allows `ImagePreview` modal graphics when it is the topmost overlay, and allows `HtmlPreview`
/// inline graphics (`html:*`) when `HtmlPreview` is the topmost overlay.
fn pixel_graphics_allowed_for_overlays(overlays: &[Overlay], cache_key: &str) -> bool {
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

fn parse_pixel_key(key: &str) -> (&str, Option<(u16, u16, u16, u16)>) {
    if let Some((base, crop_str)) = key.rsplit_once("#crop:") {
        let mut parts = crop_str.split(',');
        if let (Some(sx), Some(sy), Some(vw), Some(vh), None) = (
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next(),
        ) {
            return (base, Some((sx, sy, vw, vh)));
        }
    }
    (key, None)
}

struct TerminalGuard {
    keyboard_enhanced: bool,
    kitty_used: bool,
    pixel_tracker: PixelLayerTracker,
    #[cfg(windows)]
    orig_conin_mode: Option<u32>,
}

type TerminalSession = (
    TerminalGuard,
    Terminal<CrosstermBackend<BufWriter<Stdout>>>,
    TerminalGraphicsCaps,
);

type FetchedImageBytes = (Option<Arc<[u8]>>, Result<Arc<[u8]>, String>);

impl TerminalGuard {
    fn enter(image_pref: ImageProtocolPreference) -> Result<TerminalSession> {
        #[cfg(windows)]
        let orig_conin_mode = win_console::snapshot_console_mode();

        enable_raw_mode()?;
        // Probe graphics & cell pixel dimensions while raw mode is active, BEFORE entering
        // alternate screen / mouse capture so Windows VT probe never clobbers ConPTY mouse mode.
        let graphics_caps = img_preview::probe_terminal_graphics_caps(image_pref);

        let mut stdout = io::stdout();
        #[cfg(not(windows))]
        {
            execute!(
                stdout,
                EnterAlternateScreen,
                EnableMouseCapture,
                EnableFocusChange,
                EnableBracketedPaste
            )?;
            write_vt_mouse_enable(&mut stdout)?;
        }
        #[cfg(windows)]
        {
            execute!(
                stdout,
                EnterAlternateScreen,
                EnableMouseCapture,
                EnableFocusChange
            )?;
            write_vt_mouse_enable(&mut stdout)?;
        }

        let keyboard_enhanced = if supports_keyboard_enhancement().unwrap_or(false) {
            execute!(
                stdout,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                )
            )
            .is_ok()
        } else {
            false
        };

        #[cfg(windows)]
        {
            win_console::enforce_windows_mouse_capture();
            let _ = write_vt_mouse_enable(&mut stdout);
        }

        let backend = CrosstermBackend::new(BufWriter::with_capacity(64 * 1024, stdout));
        let mut terminal = Terminal::new(backend)?;
        terminal.hide_cursor()?;
        terminal.clear()?;

        Ok((
            Self {
                keyboard_enhanced,
                kitty_used: false,
                pixel_tracker: PixelLayerTracker::default(),
                #[cfg(windows)]
                orig_conin_mode,
            },
            terminal,
            graphics_caps,
        ))
    }

    fn restore(&self) {
        let mut stdout = io::stdout();
        if self.kitty_used || KITTY_USED_GLOBAL.load(Ordering::Relaxed) {
            let _ = stdout.write_all(img_preview::kitty_delete_preview_sequence().as_bytes());
            let _ = stdout.write_all(img_preview::kitty_delete_all_sequence().as_bytes());
            let _ = stdout.flush();
        }
        if self.keyboard_enhanced {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        let _ = execute!(stdout, DisableFocusChange);
        restore_terminal_best_effort();
        #[cfg(windows)]
        win_console::restore_console_mode(self.orig_conin_mode);
    }

    fn set_mouse_capture(&self, enabled: bool) {
        let mut stdout = io::stdout();
        if enabled {
            let _ = execute!(stdout, EnableMouseCapture);
            #[cfg(windows)]
            win_console::enforce_windows_mouse_capture();
            let _ = write_vt_mouse_enable(&mut stdout);
        } else {
            let _ = write_vt_mouse_disable(&mut stdout);
            let _ = execute!(stdout, DisableMouseCapture);
            #[cfg(windows)]
            win_console::enable_windows_quick_edit();
        }
    }

    fn resume(&self, mouse_capture_enabled: bool) -> Result<()> {
        let mut stdout = io::stdout();
        enable_raw_mode()?;
        #[cfg(not(windows))]
        {
            execute!(
                stdout,
                EnterAlternateScreen,
                EnableFocusChange,
                EnableBracketedPaste
            )?;
            if mouse_capture_enabled {
                execute!(stdout, EnableMouseCapture)?;
                write_vt_mouse_enable(&mut stdout)?;
            }
        }
        #[cfg(windows)]
        {
            execute!(stdout, EnterAlternateScreen, EnableFocusChange)?;
            if mouse_capture_enabled {
                execute!(stdout, EnableMouseCapture)?;
                write_vt_mouse_enable(&mut stdout)?;
            }
        }
        if self.keyboard_enhanced {
            let _ = execute!(
                stdout,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                )
            );
        }
        #[cfg(windows)]
        {
            if mouse_capture_enabled {
                win_console::enforce_windows_mouse_capture();
                let _ = write_vt_mouse_enable(&mut stdout);
            } else {
                win_console::enable_windows_quick_edit();
            }
        }
        Ok(())
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn install_panic_hook(keyboard_enhanced: bool, orig_conin_mode: Option<u32>) {
    #[cfg(not(windows))]
    let _ = orig_conin_mode;
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let mut stdout = io::stdout();
        if KITTY_USED_GLOBAL.load(Ordering::Relaxed) {
            let _ = stdout.write_all(img_preview::kitty_delete_preview_sequence().as_bytes());
            let _ = stdout.write_all(img_preview::kitty_delete_all_sequence().as_bytes());
            let _ = stdout.flush();
        }
        if keyboard_enhanced {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        let _ = execute!(stdout, DisableFocusChange);
        restore_terminal_best_effort();
        #[cfg(windows)]
        win_console::restore_console_mode(orig_conin_mode);
        prev(info);
    }));
}

fn has_active_spinner(app: &AppState, ui: &UiState) -> bool {
    app.syncing || ui.tasks.first_running().is_some()
}

fn next_ui_deadline(app: &AppState, ui: &UiState, now: Instant) -> Option<Instant> {
    let spinner = has_active_spinner(app, ui).then(|| now + SPINNER_TICK_INTERVAL);
    earliest_deadline(spinner, ui.toasts.next_expiry())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutSnapshot {
    active_tab: ui::app::WorkspaceTab,
    overlays_len: usize,
    top_overlay: Option<ui::overlays::OverlayKind>,
    show_nav_rail: bool,
    board_drawer_open: bool,
    confluence_toc_open: bool,
    issue_local_filter_active: bool,
    confluence_space_filter_active: bool,
    nav_width_override: Option<u16>,
    drawer_width_override: Option<u16>,
    term_size: (u16, u16),
}

impl LayoutSnapshot {
    fn capture(ui: &UiState) -> Self {
        Self {
            active_tab: ui.active_tab,
            overlays_len: ui.overlays.len(),
            top_overlay: ui.overlays.last().map(Overlay::kind),
            show_nav_rail: ui.show_nav_rail,
            board_drawer_open: ui.board_ui.drawer_open,
            confluence_toc_open: ui.confluence_ui.toc_open,
            issue_local_filter_active: ui.issue_ui.local_filter_active,
            confluence_space_filter_active: ui.confluence_ui.space_filter_active,
            nav_width_override: ui.nav_width_override,
            drawer_width_override: ui.drawer_width_override,
            term_size: (ui.term_width, ui.term_height),
        }
    }
}

fn event_invalidates_hitmap(ev: &CrosstermEvent) -> bool {
    matches!(
        ev,
        CrosstermEvent::Resize(_, _)
            | CrosstermEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Down(_)
                    | MouseEventKind::ScrollUp
                    | MouseEventKind::ScrollDown
                    | MouseEventKind::ScrollLeft
                    | MouseEventKind::ScrollRight,
                ..
            })
    )
}

struct PixelDecodeMsg {
    cache_key: String,
    att_id: String,
    raw_bytes: Option<Arc<[u8]>>,
    rendered: std::result::Result<RenderedTerminalImage, String>,
}

/// Manages startup-probed terminal graphics capabilities, the 8 MiB decoded image cache
/// (stored once in `AppState::pixel_image_cache` without duplicate clones),
/// raw attachment byte reuse across protocol/zoom toggles, and synchronized pixel placement state.
struct PixelPreviewRuntime {
    graphics_caps: TerminalGraphicsCaps,
    decoded_order: VecDeque<(String, usize)>,
    decoded_bytes: usize,
    raw_cache: HashMap<String, Arc<[u8]>>,
    raw_order: VecDeque<String>,
    raw_bytes: usize,
    in_flight: HashSet<String>,
    active_pixel_graphic: Option<(String, Rect, TerminalImageProtocol)>,
    pixel_tx: mpsc::UnboundedSender<PixelDecodeMsg>,
    pixel_rx: mpsc::UnboundedReceiver<PixelDecodeMsg>,
}

impl PixelPreviewRuntime {
    fn new(graphics_caps: TerminalGraphicsCaps) -> Self {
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

        while self.raw_order.len() > MAX_RAW_IMAGE_CACHE_ENTRIES {
            let Some(evicted) = self.raw_order.pop_front() else {
                break;
            };
            if let Some(removed) = self.raw_cache.remove(&evicted) {
                self.raw_bytes = self.raw_bytes.saturating_sub(removed.len());
            }
        }

        while self.raw_bytes > MAX_RAW_IMAGE_CACHE_BYTES && self.raw_order.len() > 1 {
            let Some(evicted) = self.raw_order.pop_front() else {
                break;
            };
            if let Some(removed) = self.raw_cache.remove(&evicted) {
                self.raw_bytes = self.raw_bytes.saturating_sub(removed.len());
            }
        }
    }

    fn sync_overlay_state(&mut self, app: &mut AppState, ui: &mut UiState) {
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

    fn handle_pixel_msg(&mut self, app: &mut AppState, ui: &mut UiState, msg: PixelDecodeMsg) {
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

    fn set_active_pixel_graphic(
        &mut self,
        ui: &mut UiState,
        active: Option<(String, Rect, TerminalImageProtocol)>,
    ) {
        self.active_pixel_graphic = active.clone();
        if let Some(Overlay::ImagePreview(ov)) = ui.overlays.last_mut() {
            ov.active_pixel_graphic = active;
        }
    }

    fn clear_graphics_before_suspend(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<BufWriter<Stdout>>>,
        ui: &mut UiState,
        guard: &mut TerminalGuard,
    ) {
        let plan = guard.pixel_tracker.plan_transition(
            &[],
            (ui.term_width, ui.term_height),
            guard.kitty_used,
        );
        if plan.delete_kitty
            || self
                .active_pixel_graphic
                .as_ref()
                .is_some_and(|(_, _, proto)| *proto == TerminalImageProtocol::Kitty)
        {
            let _ = terminal
                .backend_mut()
                .write_all(img_preview::kitty_delete_preview_sequence().as_bytes());
            let _ = terminal
                .backend_mut()
                .write_all(img_preview::kitty_delete_all_sequence().as_bytes());
            guard.kitty_used = false;
        }
        for rect in &plan.erase_rects {
            let erase = img_preview::erase_pixel_rect_sequence(
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                ui.term_width,
                ui.term_height,
            );
            if !erase.is_empty() {
                let _ = terminal.backend_mut().write_all(erase.as_bytes());
            }
        }
        let _ = terminal.backend_mut().flush();
        guard.pixel_tracker.clear();
        self.set_active_pixel_graphic(ui, None);
    }
}

fn theme_preview_bg_rgb(theme: &ui::theme::Theme) -> (u8, u8, u8) {
    img_preview::color_to_rgb(theme.bg_elevated, img_preview::DEFAULT_PREVIEW_BG_RGB)
}

fn current_pending_pixel_graphic(
    frame_area: Rect,
    app: &AppState,
    ui: &UiState,
) -> Option<PendingPixelGraphic> {
    let Some(Overlay::ImagePreview(ov)) = ui.overlays.last() else {
        return None;
    };
    ov.pending_pixel_graphic(frame_area, app)
}

fn resolve_pixel_payload<'a>(
    cache_key: &str,
    app: &'a AppState,
) -> Option<(Cow<'a, str>, u16, u16)> {
    let (base_key, crop) = parse_pixel_key(cache_key);
    let rendered = app.pixel_image_cache.get(base_key)?;
    if let Some((sx, sy, vw, vh)) = crop {
        rendered
            .viewport_pixel_payload(sx, sy, vw, vh)
            .map(|(p, c, r)| (Cow::Owned(p), c, r))
            .or_else(|| {
                if rendered.cols <= vw && rendered.rows <= vh {
                    rendered
                        .pixel_payload
                        .as_deref()
                        .map(|p| (Cow::Borrowed(p), rendered.cols, rendered.rows))
                } else {
                    None
                }
            })
    } else {
        rendered
            .pixel_payload
            .as_deref()
            .map(|p| (Cow::Borrowed(p), rendered.cols, rendered.rows))
    }
}

/// Marks every cell inside `rects` (plus any wide-character lead cell straddling a left edge)
/// with [`CellDiffOption::AlwaysUpdate`] so Ratatui 0.30 repaints cells previously covered by
/// erased pixel graphics without clearing or redrawing the entire terminal.
fn mark_rects_always_update(buf: &mut Buffer, rects: &[Rect]) {
    let area = buf.area;
    for &rect in rects {
        let clamped = rect.intersection(area);
        if clamped.is_empty() {
            continue;
        }
        for y in clamped.top()..clamped.bottom() {
            if clamped.left() > area.left() {
                if let Some(prev) = buf.cell_mut((clamped.left() - 1, y)) {
                    if prev.symbol().width() > 1 && prev.diff_option == CellDiffOption::None {
                        prev.set_diff_option(CellDiffOption::AlwaysUpdate);
                    }
                }
            }
            for x in clamped.left()..clamped.right() {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    if cell.diff_option == CellDiffOption::None {
                        cell.set_diff_option(CellDiffOption::AlwaysUpdate);
                    }
                }
            }
        }
    }
}

fn draw_frame(
    terminal: &mut Terminal<CrosstermBackend<BufWriter<Stdout>>>,
    app: &mut AppState,
    ui: &mut UiState,
    guard: &mut TerminalGuard,
    pixel_rt: &mut PixelPreviewRuntime,
) -> Result<()> {
    let size = terminal.size()?;
    if !is_safe_terminal_area(Rect::new(0, 0, size.width, size.height)) {
        return Ok(());
    }

    pixel_rt.sync_overlay_state(app, ui);

    let sync_guard = SyncGuard::begin()?;

    let draw_res: Result<()> = (|| {
        terminal.autoresize()?;
        let (frame_area, cursor_pos) = {
            let mut frame = terminal.get_frame();
            let area = frame.area();
            let cursor = ui::draw(&mut frame, app, ui);
            (area, cursor)
        };

        let mut desired: Vec<ActivePixelGraphic> = Vec::new();
        let mut desired_inline_payloads: Vec<Option<String>> = Vec::new();

        let pending_list: Vec<PendingPixelGraphic> = if !ui.pending_pixel_graphics.is_empty() {
            std::mem::take(&mut ui.pending_pixel_graphics)
        } else if let Some(pg) = current_pending_pixel_graphic(frame_area, app, ui) {
            vec![pg]
        } else {
            Vec::new()
        };

        // Plan transitions using geometry & cache keys BEFORE encoding any viewport crops so
        // unchanged frames never re-encode PNG/Sixel payloads.
        let safe_bottom = ui.term_height.saturating_sub(1);
        for pg in pending_list {
            if !pixel_graphics_allowed_for_overlays(&ui.overlays, &pg.cache_key) {
                continue;
            }
            if pg.rect.y >= safe_bottom || pg.rect.x >= ui.term_width {
                continue;
            }
            if pg.payload.is_none() {
                let (base_key, _) = parse_pixel_key(&pg.cache_key);
                if app
                    .pixel_image_cache
                    .get(base_key)
                    .is_none_or(|r| !r.protocol.is_pixel() || r.pixel_payload.is_none())
                {
                    continue;
                }
            }
            let clamped_w = pg.rect.width.min(ui.term_width.saturating_sub(pg.rect.x));
            let clamped_h = pg.rect.height.min(safe_bottom.saturating_sub(pg.rect.y));
            if clamped_w > 0 && clamped_h > 0 {
                desired.push(ActivePixelGraphic {
                    cache_key: pg.cache_key,
                    rect: Rect::new(pg.rect.x, pg.rect.y, clamped_w, clamped_h),
                    protocol: pg.protocol,
                    cols: clamped_w,
                    rows: clamped_h,
                    payload_len: pg.payload.as_ref().map_or(0, String::len),
                });
                desired_inline_payloads.push(pg.payload);
            }
        }

        let term_size = (ui.term_width, ui.term_height);
        let plan = guard
            .pixel_tracker
            .plan_transition(&desired, term_size, guard.kitty_used);

        if plan.erase_and_redraw {
            if plan.delete_kitty {
                terminal
                    .backend_mut()
                    .write_all(img_preview::kitty_delete_preview_sequence().as_bytes())?;
                terminal
                    .backend_mut()
                    .write_all(img_preview::kitty_delete_all_sequence().as_bytes())?;
            }
            for rect in &plan.erase_rects {
                let erase = img_preview::erase_pixel_rect_sequence(
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    ui.term_width,
                    ui.term_height,
                );
                if !erase.is_empty() {
                    terminal.backend_mut().write_all(erase.as_bytes())?;
                }
            }
            terminal.backend_mut().flush()?;
            pixel_rt.set_active_pixel_graphic(ui, None);
            mark_rects_always_update(terminal.current_buffer_mut(), &plan.erase_rects);
        }

        let cursor_set_in_apply = desired.is_empty();
        let apply_cursor = if cursor_set_in_apply {
            cursor_pos.map(|(cx, cy)| Position::new(cx, cy))
        } else {
            None
        };
        let completed = terminal.apply_buffer_with_cursor(apply_cursor)?;
        if ui.drag_selection.is_pending()
            || ui.drag_selection.is_active()
            || ui.last_frame_buf.is_none()
        {
            ui.last_frame_buf = Some(completed.buffer.clone());
        }

        if plan.emit_desired {
            if !desired.is_empty() {
                let any_kitty = desired
                    .iter()
                    .any(|g| g.protocol == TerminalImageProtocol::Kitty);
                if any_kitty {
                    terminal
                        .backend_mut()
                        .write_all(img_preview::kitty_delete_all_sequence().as_bytes())?;
                    guard.kitty_used = true;
                    KITTY_USED_GLOBAL.store(true, Ordering::Relaxed);
                }
                for (idx, (graphic, inline_payload)) in
                    desired.iter_mut().zip(desired_inline_payloads).enumerate()
                {
                    let resolved = if let Some(p) = inline_payload {
                        Some(Cow::Owned(p))
                    } else {
                        resolve_pixel_payload(&graphic.cache_key, app).map(|(p, c, r)| {
                            graphic.cols = c.min(ui.term_width.saturating_sub(graphic.rect.x));
                            graphic.rows = r.min(safe_bottom.saturating_sub(graphic.rect.y));
                            graphic.rect.width = graphic.cols;
                            graphic.rect.height = graphic.rows;
                            graphic.payload_len = p.len();
                            p
                        })
                    };
                    let Some(payload) = resolved else {
                        continue;
                    };
                    queue!(
                        terminal.backend_mut(),
                        MoveTo(graphic.rect.x, graphic.rect.y)
                    )?;
                    if graphic.protocol == TerminalImageProtocol::Kitty && idx > 0 {
                        let unique_id =
                            img_preview::KITTY_PREVIEW_IMAGE_ID.saturating_add(idx as u32);
                        let patched = payload.replacen(
                            &format!(",i={},", img_preview::KITTY_PREVIEW_IMAGE_ID),
                            &format!(",i={unique_id},"),
                            1,
                        );
                        terminal.backend_mut().write_all(patched.as_bytes())?;
                    } else {
                        terminal.backend_mut().write_all(payload.as_bytes())?;
                    }
                }
                terminal.backend_mut().flush()?;
                if let Some(first) = desired.first() {
                    pixel_rt.set_active_pixel_graphic(
                        ui,
                        Some((first.cache_key.clone(), first.rect, first.protocol)),
                    );
                }
            } else {
                pixel_rt.set_active_pixel_graphic(ui, None);
            }
        } else if plan.delete_kitty {
            guard.kitty_used = false;
            pixel_rt.set_active_pixel_graphic(ui, None);
        } else if desired.is_empty() {
            pixel_rt.set_active_pixel_graphic(ui, None);
        }

        guard.pixel_tracker.commit(desired, term_size);

        if plan.emit_desired || !cursor_set_in_apply {
            if let Some((cx, cy)) = cursor_pos {
                let _ = terminal.show_cursor();
                let _ = terminal.set_cursor_position((cx, cy));
            } else {
                let _ = terminal.hide_cursor();
            }
        }
        terminal.backend_mut().flush()?;
        Ok(())
    })();

    let _ = terminal.backend_mut().flush();
    let finish_res = sync_guard.finish();
    draw_res?;
    finish_res?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TermEventOutcome {
    Continue,
    /// Layout, tab, overlay, or mouse-click target changed; redraw immediately so
    /// `ui.hitmap` is rebuilt before any subsequent queued mouse event is processed.
    RedrawNow,
    /// Terminal dimensions changed; re-probe `cell_px` safely (pausing `EventReader` on Windows)
    /// and reload any active image preview before redrawing.
    Resized,
    Quit,
}

fn hover_pos_is_reactive(pos: Option<ratatui::layout::Position>, ui: &UiState) -> bool {
    let Some(p) = pos else {
        return false;
    };
    let hit = ui.hitmap.hit(p.y, p.x);
    if matches!(
        hit,
        Some(ui::hitmap::HitTarget::PaneDivider(_) | ui::hitmap::HitTarget::Scrollbar { .. })
    ) {
        return true;
    }
    let detail_scrollable = match ui.active_tab {
        ui::app::WorkspaceTab::Issues => ui.issue_ui.detail_max_scroll > 0,
        ui::app::WorkspaceTab::Board => {
            ui.board_ui.drawer_open && ui.board_ui.detail_max_scroll > 0
        }
        ui::app::WorkspaceTab::Confluence => ui.confluence_ui.reader_max_scroll > 0,
        _ => false,
    };
    if !detail_scrollable {
        return false;
    }
    ui.hitmap
        .hit_rect_matching(p.y, p.x, |t| matches!(t, ui::hitmap::HitTarget::DetailPane))
        .is_some()
}

fn flush_pending_terminal_io(guard: &TerminalGuard, ui: &mut UiState) {
    if let Some(enabled) = ui.pending_mouse_capture.take() {
        guard.set_mouse_capture(enabled);
    }
    if let Some(seq) = ui.pending_osc52.take() {
        let mut stdout = io::stdout();
        let _ = stdout.write_all(seq.as_bytes());
        let _ = stdout.flush();
    }
}

fn handle_terminal_event(
    ev: CrosstermEvent,
    app: &mut AppState,
    ui: &mut UiState,
    pixel_rt: &mut PixelPreviewRuntime,
    dirty: &mut bool,
) -> TermEventOutcome {
    let before = LayoutSnapshot::capture(ui);
    let mut force_redraw = event_invalidates_hitmap(&ev);

    match ev {
        CrosstermEvent::Key(key) => {
            if let Some(act) = event::key_to_action(
                key,
                ui.active_tab,
                ui.focus,
                ui.has_overlay(),
                ui.accepts_text_input(),
                &ui.keymap,
            ) {
                *dirty = true;
                if action::dispatch(act, app, ui) {
                    return TermEventOutcome::Quit;
                }
                pixel_rt.sync_overlay_state(app, ui);
            }
        }
        CrosstermEvent::Mouse(mouse) => {
            if let Some(act) = event::mouse_to_action(mouse, &ui.hitmap) {
                match act {
                    Action::MouseMove { row, col } => {
                        let next_pos = ratatui::layout::Position::new(col, row);
                        if ui.hover.pos == Some(next_pos) {
                            return TermEventOutcome::Continue;
                        }
                        let prev_pos = ui.hover.pos;
                        let prev_picker_hover = ui.theme_picker_hover;
                        let _ = action::dispatch(act, app, ui);
                        if matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_))) {
                            if ui.theme_picker_hover != prev_picker_hover {
                                *dirty = true;
                            }
                        } else if !ui.has_overlay()
                            && (hover_pos_is_reactive(prev_pos, ui)
                                || hover_pos_is_reactive(ui.hover.pos, ui))
                        {
                            *dirty = true;
                        }
                        return TermEventOutcome::Continue;
                    }
                    Action::MouseDrag { .. } => {
                        let _ = action::dispatch(act, app, ui);
                        if ui.divider_drag.is_dragging()
                            || ui.scrollbar_drag.is_dragging()
                            || ui.drag_selection.is_active()
                        {
                            *dirty = true;
                        }
                        return TermEventOutcome::Continue;
                    }
                    Action::MouseUp { .. } => {
                        let had_drag = ui.divider_drag.is_dragging()
                            || ui.scrollbar_drag.is_dragging()
                            || ui.drag_selection.is_active();
                        let _ = action::dispatch(act, app, ui);
                        if had_drag || ui.pending_osc52.is_some() {
                            *dirty = true;
                            force_redraw = true;
                        }
                    }
                    other => {
                        if matches!(
                            other,
                            Action::MouseClick { .. } | Action::MouseRightClick { .. }
                        ) {
                            force_redraw = true;
                        }
                        *dirty = true;
                        if action::dispatch(other, app, ui) {
                            return TermEventOutcome::Quit;
                        }
                        pixel_rt.sync_overlay_state(app, ui);
                    }
                }
            }
        }
        CrosstermEvent::Paste(text) => {
            *dirty = true;
            if action::dispatch(Action::Paste(text), app, ui) {
                return TermEventOutcome::Quit;
            }
            pixel_rt.sync_overlay_state(app, ui);
        }
        CrosstermEvent::Resize(w, h) => {
            ui.term_width = w;
            ui.term_height = h;
            *dirty = true;
            return TermEventOutcome::Resized;
        }
        CrosstermEvent::FocusGained => {
            app.handle_focus_gained(ui);
        }
        _ => {}
    }

    if force_redraw || LayoutSnapshot::capture(ui) != before {
        TermEventOutcome::RedrawNow
    } else {
        TermEventOutcome::Continue
    }
}

pub async fn run(
    config: AppConfig,
    auth: AuthManager,
    client: AtlassianClient,
    storage: Storage,
) -> Result<()> {
    run_with_persona(config, Persona::detect(), auth, client, storage).await
}

pub async fn run_with_persona(
    config: AppConfig,
    persona: Persona,
    auth: AuthManager,
    client: AtlassianClient,
    storage: Storage,
) -> Result<()> {
    run_with_persona_and_theme(config, persona, auth, client, storage, None).await
}

pub async fn run_with_persona_and_theme(
    config: AppConfig,
    persona: Persona,
    auth: AuthManager,
    client: AtlassianClient,
    storage: Storage,
    theme_override: Option<String>,
) -> Result<()> {
    let (core_tx, mut core_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel::<UiMsg>();

    let sync_ctrl = match crate::atlassian::SiteClientPool::from_config(&config) {
        Ok(pool) if pool.enabled_clients().len() > 1 => {
            let targets = sync::sync_targets(&pool);
            sync::spawn_multi_site_sync_engine(
                config.clone(),
                targets,
                storage.clone(),
                sync::DEFAULT_MULTI_SITE_CONCURRENCY,
                core_tx,
            )
        }
        _ => sync::spawn_sync_engine(config.clone(), client.clone(), storage.clone(), core_tx),
    };

    let mut ui = UiState::from_config_with_persona(&config, persona);
    ui.theme = ui::theme::Theme::resolve_theme(
        config.theme,
        config.theme_name.as_deref(),
        theme_override.as_deref(),
        &crate::config::config_dir(),
    );
    let mut app = AppState::new_with_persona(
        config,
        persona,
        auth,
        client,
        storage,
        sync_ctrl.clone(),
        ui_tx,
    );
    app.cli_theme_override = theme_override;
    app.load_cached_initial();
    app.apply_default_selection(&mut ui);
    app.spawn_bootstrap(&mut ui);
    app.sync_open_item_watch(&ui);

    let (mut guard, mut terminal, graphics_caps) = TerminalGuard::enter(app.config.image_protocol)?;
    #[cfg(windows)]
    let orig_conin_mode = guard.orig_conin_mode;
    #[cfg(not(windows))]
    let orig_conin_mode = None;
    install_panic_hook(guard.keyboard_enhanced, orig_conin_mode);

    ui.graphics_caps = graphics_caps;
    let mut pixel_rt = PixelPreviewRuntime::new(graphics_caps);

    let (term_ev_tx, mut term_ev_rx) = mpsc::unbounded_channel::<CrosstermEvent>();
    let event_reader = EventReader::spawn(move |ev| term_ev_tx.send(ev).is_ok())?;
    let mut pacer = FramePacer::default();
    let mut dirty = true;
    let mut force_immediate_draw = true;
    let mut next_spinner_at: Option<Instant> = None;
    let mut term_backlog: VecDeque<CrosstermEvent> = VecDeque::new();

    loop {
        if let Some((target, initial)) = ui.editor_request.take() {
            event_reader.pause();
            pixel_rt.clear_graphics_before_suspend(&mut terminal, &mut ui, &mut guard);
            guard.restore();
            let result = text_edit::external_edit(&initial);
            guard.resume(ui.hover.capture_enabled)?;
            terminal.clear()?;
            event_reader.resume();
            dirty = true;
            force_immediate_draw = true;

            match result {
                Ok(edited) => {
                    apply_external_edit_result(&mut ui, target, edited);
                    ui.success("Updated content from external editor");
                }
                Err(err) => {
                    ui.error(format!("Failed to launch external editor: {err}"));
                }
            }
        }

        if dirty {
            let now = Instant::now();
            if force_immediate_draw || pacer.next_render_delay(now).is_none() {
                app.sync_open_item_watch(&ui);
                draw_frame(&mut terminal, &mut app, &mut ui, &mut guard, &mut pixel_rt)?;
                pacer.mark_rendered(Instant::now());
                dirty = false;
                force_immediate_draw = false;
            }
        }

        let mut should_quit = false;
        let mut needs_immediate_redraw = false;
        let mut needs_resize_probe = false;
        if term_backlog.is_empty() {
            let now = Instant::now();
            if !has_active_spinner(&app, &ui) {
                next_spinner_at = None;
            } else if next_spinner_at.is_none() {
                next_spinner_at = Some(now + SPINNER_TICK_INTERVAL);
            }
            let ui_deadline = if let Some(sp_at) = next_spinner_at {
                earliest_deadline(Some(sp_at), ui.toasts.next_expiry())
            } else {
                next_ui_deadline(&app, &ui, now)
            };
            let render_deadline = if dirty {
                pacer.next_render_deadline(now)
            } else {
                None
            };
            let wake_deadline = earliest_deadline(ui_deadline, render_deadline);

            tokio::select! {
                () = async {
                    match wake_deadline {
                        Some(deadline) => {
                            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    let tick_now = Instant::now();
                    let before = ui.toasts.len();
                    ui.toasts.tick(tick_now);
                    if ui.toasts.len() != before {
                        dirty = true;
                    }
                    if has_active_spinner(&app, &ui) {
                        if next_spinner_at.is_none_or(|at| tick_now >= at) {
                            next_spinner_at = Some(tick_now + SPINNER_TICK_INTERVAL);
                            dirty = true;
                        }
                    } else {
                        next_spinner_at = None;
                    }
                }
                maybe_core = core_rx.recv() => {
                    match maybe_core {
                        Some(ev) => {
                            let before = LayoutSnapshot::capture(&ui);
                            app.handle_core_event(&mut ui, ev);
                            dirty = true;
                            if LayoutSnapshot::capture(&ui) != before {
                                needs_immediate_redraw = true;
                            }
                        }
                        None => should_quit = true,
                    }
                }
                maybe_ui = ui_rx.recv() => {
                    if let Some(msg) = maybe_ui {
                        let before = LayoutSnapshot::capture(&ui);
                        app.handle_ui_msg(&mut ui, msg);
                        dirty = true;
                        if LayoutSnapshot::capture(&ui) != before {
                            needs_immediate_redraw = true;
                        }
                    }
                }
                maybe_px = pixel_rt.pixel_rx.recv() => {
                    if let Some(msg) = maybe_px {
                        pixel_rt.handle_pixel_msg(&mut app, &mut ui, msg);
                        dirty = true;
                    }
                }
                maybe_ev = term_ev_rx.recv() => {
                    match maybe_ev {
                        Some(ev) => {
                            let mut coalesced = Vec::with_capacity(1);
                            coalesce_pushed_event(&mut coalesced, ev);
                            while matches!(
                                coalesced.last(),
                                Some(CrosstermEvent::Mouse(MouseEvent {
                                    kind: MouseEventKind::Moved,
                                    ..
                                }))
                            ) {
                                match term_ev_rx.try_recv() {
                                    Ok(next_ev) => {
                                        let is_moved = matches!(
                                            next_ev,
                                            CrosstermEvent::Mouse(MouseEvent {
                                                kind: MouseEventKind::Moved,
                                                ..
                                            })
                                        );
                                        coalesce_pushed_event(&mut coalesced, next_ev);
                                        if !is_moved {
                                            break;
                                        }
                                    }
                                    Err(mpsc::error::TryRecvError::Disconnected) => {
                                        should_quit = true;
                                        break;
                                    }
                                    Err(mpsc::error::TryRecvError::Empty) => break,
                                }
                            }
                            term_backlog.extend(coalesced);
                        }
                        None => should_quit = true,
                    }
                }
            }
        }
        if should_quit {
            break;
        }

        if let Some(ev) = term_backlog.pop_front() {
            let outcome = handle_terminal_event(ev, &mut app, &mut ui, &mut pixel_rt, &mut dirty);
            flush_pending_terminal_io(&guard, &mut ui);
            match outcome {
                TermEventOutcome::Quit => should_quit = true,
                TermEventOutcome::RedrawNow => needs_immediate_redraw = true,
                TermEventOutcome::Resized => {
                    needs_immediate_redraw = true;
                    needs_resize_probe = true;
                }
                TermEventOutcome::Continue => {}
            }
        }
        if should_quit {
            break;
        }

        // Dual-bounded event draining (BATCH_EVENT_CAP = 4096, BATCH_TIME_CAP = 16ms) with
        // hover-storm coalescing, stopping immediately after mouse clicks, scrolls, resizes,
        // or any tab/overlay/layout change so subsequent clicks hit-test a fresh hitmap.
        let batch_start = Instant::now();
        let mut drained = 0usize;
        while drained < BATCH_EVENT_CAP
            && batch_start.elapsed() < BATCH_TIME_CAP
            && ui.editor_request.is_none()
            && !needs_immediate_redraw
        {
            let mut progressed = false;
            while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                match core_rx.try_recv() {
                    Ok(ev) => {
                        let before = LayoutSnapshot::capture(&ui);
                        app.handle_core_event(&mut ui, ev);
                        dirty = true;
                        drained += 1;
                        progressed = true;
                        if LayoutSnapshot::capture(&ui) != before {
                            needs_immediate_redraw = true;
                            break;
                        }
                    }
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        should_quit = true;
                        break;
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                }
            }
            if should_quit || needs_immediate_redraw {
                break;
            }
            while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                match ui_rx.try_recv() {
                    Ok(msg) => {
                        let before = LayoutSnapshot::capture(&ui);
                        app.handle_ui_msg(&mut ui, msg);
                        dirty = true;
                        drained += 1;
                        progressed = true;
                        if LayoutSnapshot::capture(&ui) != before {
                            needs_immediate_redraw = true;
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            if needs_immediate_redraw {
                break;
            }
            while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                match pixel_rt.pixel_rx.try_recv() {
                    Ok(msg) => {
                        pixel_rt.handle_pixel_msg(&mut app, &mut ui, msg);
                        dirty = true;
                        drained += 1;
                        progressed = true;
                    }
                    Err(_) => break,
                }
            }
            if term_backlog.is_empty() {
                let mut coalesced: Vec<CrosstermEvent> = Vec::new();
                while drained < BATCH_EVENT_CAP && batch_start.elapsed() < BATCH_TIME_CAP {
                    match term_ev_rx.try_recv() {
                        Ok(ev) => {
                            let stops_pull = event_invalidates_hitmap(&ev);
                            coalesce_pushed_event(&mut coalesced, ev);
                            drained += 1;
                            progressed = true;
                            if stops_pull {
                                break;
                            }
                        }
                        Err(mpsc::error::TryRecvError::Disconnected) => {
                            should_quit = true;
                            break;
                        }
                        Err(mpsc::error::TryRecvError::Empty) => break,
                    }
                }
                term_backlog.extend(coalesced);
            }
            while let Some(ev) = term_backlog.pop_front() {
                if ui.editor_request.is_some() {
                    term_backlog.push_front(ev);
                    break;
                }
                progressed = true;
                let outcome =
                    handle_terminal_event(ev, &mut app, &mut ui, &mut pixel_rt, &mut dirty);
                flush_pending_terminal_io(&guard, &mut ui);
                match outcome {
                    TermEventOutcome::Quit => {
                        should_quit = true;
                        break;
                    }
                    TermEventOutcome::RedrawNow => {
                        needs_immediate_redraw = true;
                        break;
                    }
                    TermEventOutcome::Resized => {
                        needs_immediate_redraw = true;
                        needs_resize_probe = true;
                        break;
                    }
                    TermEventOutcome::Continue => {}
                }
                if batch_start.elapsed() >= BATCH_TIME_CAP {
                    break;
                }
            }
            if should_quit || needs_immediate_redraw || !progressed {
                break;
            }
        }
        if needs_immediate_redraw {
            force_immediate_draw = true;
        }
        if should_quit {
            break;
        }
        if needs_resize_probe {
            #[cfg(windows)]
            {
                event_reader.pause();
                let _ = img_preview::refresh_cell_pixel_size(&mut pixel_rt.graphics_caps);
                if ui.hover.capture_enabled {
                    win_console::enforce_windows_mouse_capture();
                    let _ = write_vt_mouse_enable(terminal.backend_mut());
                } else {
                    win_console::enable_windows_quick_edit();
                }
                event_reader.resume();
            }
            #[cfg(not(windows))]
            {
                let _ = img_preview::refresh_cell_pixel_size(&mut pixel_rt.graphics_caps);
            }
            ui.graphics_caps = pixel_rt.graphics_caps;
            let has_img_preview = if let Some(Overlay::ImagePreview(ov)) = ui.overlays.last_mut() {
                ov.apply_graphics_caps(pixel_rt.graphics_caps);
                true
            } else {
                false
            };
            if has_img_preview {
                let _ = action::dispatch(Action::LoadPreviewImage, &mut app, &mut ui);
                pixel_rt.sync_overlay_state(&mut app, &mut ui);
            }
            force_immediate_draw = true;
        }
    }

    app.html_server.shutdown();
    let _ = sync_ctrl.request(SyncCommand::Shutdown);
    event_reader.pause();
    drop(event_reader);
    drop(guard);
    Ok(())
}

fn apply_external_edit_result(ui: &mut UiState, target: ExternalEditorTarget, edited: String) {
    let Some(top) = ui.overlays.last_mut() else {
        return;
    };
    match (target, top) {
        (ExternalEditorTarget::IssueFormDescription, Overlay::IssueForm(form)) => {
            form.description.set_text(edited);
        }
        (ExternalEditorTarget::PageFormBody, Overlay::PageForm(form)) => {
            form.body.set_text(edited);
        }
        (ExternalEditorTarget::CommentBody, Overlay::Comment(comment)) => {
            comment.body.set_text(edited);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AttachmentItem;
    use crate::ui::overlays::image_preview::ImagePreviewOverlay;

    fn make_test_app_and_ui() -> (AppState, UiState) {
        let cfg = AppConfig::default();
        let auth = AuthManager::new("test");
        let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
        let storage = Storage::open_in_memory().unwrap();
        let (core_tx, _) = mpsc::unbounded_channel();
        let sync_ctrl =
            sync::spawn_sync_engine(cfg.clone(), client.clone(), storage.clone(), core_tx);
        let (ui_tx, _) = mpsc::unbounded_channel();
        let app = AppState::new_with_persona(
            cfg.clone(),
            Persona::Jira,
            auth,
            client,
            storage,
            sync_ctrl,
            ui_tx,
        );
        let ui = UiState::from_config_with_persona(&cfg, Persona::Jira);
        (app, ui)
    }

    fn make_stub_rendered_image(
        width_px: u32,
        height_px: u32,
        cols: u16,
        rows: u16,
        protocol: TerminalImageProtocol,
        lines: Vec<ratatui::text::Line<'static>>,
        pixel_payload: Option<String>,
    ) -> RenderedTerminalImage {
        let mut png = Vec::new();
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::new(1, 1));
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode 1x1 test png");
        let mut rendered = img_preview::render_halfblocks(&png, 1, 1).expect("render 1x1 stub");
        rendered.width_px = width_px;
        rendered.height_px = height_px;
        rendered.cols = cols;
        rendered.rows = rows;
        rendered.format_label = "PNG".into();
        rendered.protocol = protocol;
        rendered.lines = lines;
        rendered.pixel_payload = pixel_payload;
        rendered
    }

    #[tokio::test]
    async fn pixel_runtime_tracks_pending_overlay_and_syncs_eviction() {
        let (mut app, mut ui) = make_test_app_and_ui();
        let caps = TerminalGraphicsCaps {
            protocol: TerminalImageProtocol::Kitty,
            cell_px: (8, 16),
            cell_px_exact: true,
        };
        let mut rt = PixelPreviewRuntime::new(caps);
        let att = AttachmentItem {
            id: "att-9".into(),
            filename: "diagram.png".into(),
            mime_type: "image/png".into(),
            size: 1024,
            author_name: None,
            created_at: String::new(),
            content_url: String::new(),
            thumbnail_url: None,
        };
        let ov = ImagePreviewOverlay::from_attachments("ATL-9", &[att], None).unwrap();
        ui.push_overlay(Overlay::ImagePreview(ov));
        rt.sync_overlay_state(&mut app, &mut ui);

        let area = Rect::new(0, 0, 100, 30);
        let cache_key = match ui.overlays.last() {
            Some(Overlay::ImagePreview(ov)) => {
                assert_eq!(ov.protocol, TerminalImageProtocol::Kitty);
                let cur = ov.current().unwrap();
                ov.preview_image_cache_key(cur, area.width, area.height)
            }
            _ => panic!("expected ImagePreview overlay"),
        };
        rt.handle_pixel_msg(
            &mut app,
            &mut ui,
            PixelDecodeMsg {
                cache_key: cache_key.clone(),
                att_id: "att-9".into(),
                raw_bytes: Some(Arc::from(vec![1u8, 2, 3, 4])),
                rendered: Ok(make_stub_rendered_image(
                    640,
                    360,
                    40,
                    12,
                    TerminalImageProtocol::Kitty,
                    Vec::new(),
                    Some("\x1b_Gf=100,a=T,q=2,i=4242,c=40,r=12,C=1,m=0;AA==\x1b\\".into()),
                )),
            },
        );

        assert!(rt.raw_cache.contains_key("att-9"));
        let pending = current_pending_pixel_graphic(area, &app, &ui)
            .expect("pending pixel graphic should resolve from cache");
        assert_eq!(pending.cache_key, cache_key);
        assert_eq!(pending.protocol, TerminalImageProtocol::Kitty);

        // Closing overlay clears pending pixel graphic
        ui.pop_overlay();
        assert!(current_pending_pixel_graphic(area, &app, &ui).is_none());

        let _ = app.sync_ctrl.request(SyncCommand::Shutdown);
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_mouse_capture_mode_bits() {
        // 0x0098 = ENABLE_WINDOW_INPUT (0x0008) | ENABLE_MOUSE_INPUT (0x0010) | ENABLE_EXTENDED_FLAGS (0x0080)
        assert_eq!(win_console::TUI_MOUSE_CAPTURE_MODE, 0x0098);
        assert_eq!(win_console::TUI_MOUSE_CAPTURE_MODE & 0x0040, 0); // QuickEdit cleared
        assert_eq!(win_console::TUI_MOUSE_CAPTURE_MODE & 0x0200, 0); // VTInput cleared

        // 0x00C8 = ENABLE_WINDOW_INPUT (0x0008) | ENABLE_QUICK_EDIT_MODE (0x0040) | ENABLE_EXTENDED_FLAGS (0x0080)
        assert_eq!(win_console::TUI_QUICK_EDIT_MODE, 0x00C8);
        assert_ne!(win_console::TUI_QUICK_EDIT_MODE & 0x0040, 0); // QuickEdit restored
        assert_eq!(win_console::TUI_QUICK_EDIT_MODE & 0x0010, 0); // MouseInput cleared
    }

    #[test]
    fn test_vt_mouse_enable_and_disable_ansi_sequences() {
        let mut enable_buf = Vec::new();
        write_vt_mouse_enable(&mut enable_buf).unwrap();
        assert_eq!(
            String::from_utf8(enable_buf).unwrap(),
            bitefoundry_tui_mouse::VT_ENABLE_MOUSE_ANY
        );

        let mut disable_buf = Vec::new();
        write_vt_mouse_disable(&mut disable_buf).unwrap();
        assert_eq!(
            String::from_utf8(disable_buf).unwrap(),
            bitefoundry_tui_mouse::VT_DISABLE_MOUSE
        );
    }

    #[test]
    fn test_parse_pixel_key_and_pixel_layer_tracker_erase_transitions() {
        assert_eq!(
            parse_pixel_key("att-1:80x120:sixel#crop:2,10,60,20"),
            ("att-1:80x120:sixel", Some((2, 10, 60, 20)))
        );
        assert_eq!(
            parse_pixel_key("att-1:80x120:sixel"),
            ("att-1:80x120:sixel", None)
        );

        let mut tracker = PixelLayerTracker::default();
        let img_a = ActivePixelGraphic {
            cache_key: "att-1:80x120:sixel#crop:0,0,60,20".into(),
            rect: Rect::new(10, 4, 60, 20),
            protocol: TerminalImageProtocol::Sixel,
            cols: 60,
            rows: 20,
            payload_len: 4096,
        };
        tracker.commit(vec![img_a.clone()], (120, 36));

        // Same graphic & size -> no erase, no re-emit
        let same = tracker.plan_transition(std::slice::from_ref(&img_a), (120, 36), false);
        assert!(!same.erase_and_redraw);
        assert!(!same.emit_desired);

        // Sixel scroll crop on same rect -> re-emit without full clear flicker
        let scrolled = ActivePixelGraphic {
            cache_key: "att-1:80x120:sixel#crop:0,4,60,20".into(),
            ..img_a.clone()
        };
        let crop_plan = tracker.plan_transition(&[scrolled], (120, 36), false);
        assert!(!crop_plan.erase_and_redraw);
        assert!(crop_plan.emit_desired);

        // Closing preview / switching away -> erase_and_redraw with previous rect
        let close_plan = tracker.plan_transition(&[], (120, 36), false);
        assert!(close_plan.erase_and_redraw);
        assert_eq!(close_plan.erase_rects, vec![img_a.rect]);
        assert!(!close_plan.emit_desired);

        // Terminal resize -> erase_and_redraw + re-emit
        let resize_plan = tracker.plan_transition(&[img_a], (130, 36), false);
        assert!(resize_plan.erase_and_redraw);
        assert!(resize_plan.emit_desired);

        // Overlay Z-order guard: modal stacked above ImagePreview blocks pixels
        let att = AttachmentItem {
            id: "1".into(),
            filename: "a.png".into(),
            mime_type: "image/png".into(),
            size: 100,
            author_name: None,
            created_at: String::new(),
            content_url: String::new(),
            thumbnail_url: None,
        };
        let modal = ImagePreviewOverlay::from_attachments("ATL-1", &[att], None).unwrap();
        assert!(pixel_graphics_allowed_for_overlays(
            &[Overlay::ImagePreview(modal.clone())],
            "1:80x24:sixel"
        ));
        assert!(!pixel_graphics_allowed_for_overlays(
            &[Overlay::ImagePreview(modal), Overlay::Help],
            "1:80x24:sixel"
        ));
        assert!(!pixel_graphics_allowed_for_overlays(
            &[Overlay::command_palette()],
            "inline:1"
        ));
    }

    #[test]
    fn mark_rects_always_update_forces_diff_only_on_erased_pixel_cells() {
        let prev = Buffer::with_lines([
            "header line ",
            "한글text1234",
            "body content",
            "footer bar  ",
        ]);
        let mut next = prev.clone();

        // Identical buffers produce zero diff before marking.
        assert!(prev.diff(&next).is_empty());

        // Erase rect straddles '글' (cols 2..4) starting at x=3, width=5, height=2 (rows 1..3).
        mark_rects_always_update(&mut next, &[Rect::new(3, 1, 5, 2)]);

        let diff = prev.diff(&next);
        assert!(!diff.is_empty());
        // Header row 0 and footer row 3 remain untouched (no full-screen redraw!).
        assert!(diff.iter().all(|&(_, y, _)| y == 1 || y == 2));
        // Wide glyph lead cell at (2, 1) is included so CJK character is not split.
        assert!(diff.iter().any(|&(x, y, _)| x == 2 && y == 1));
        assert!(diff.iter().any(|&(x, y, _)| x == 4 && y == 1));
        assert!(diff.iter().any(|&(x, y, _)| x == 3 && y == 2));
    }

    #[test]
    fn event_invalidates_hitmap_for_clicks_scrolls_and_resizes() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton};

        let click = CrosstermEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        let wheel = CrosstermEvent::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 10,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        let moved = CrosstermEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 10,
            row: 5,
            modifiers: KeyModifiers::NONE,
        });
        assert!(event_invalidates_hitmap(&click));
        assert!(event_invalidates_hitmap(&wheel));
        assert!(event_invalidates_hitmap(&CrosstermEvent::Resize(100, 30)));
        assert!(!event_invalidates_hitmap(&moved));
        assert!(!event_invalidates_hitmap(&CrosstermEvent::Key(
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)
        )));
    }

    #[tokio::test]
    async fn event_reader_channel_try_recv_is_non_blocking_and_wakes_immediately() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let (tx, mut rx) = mpsc::unbounded_channel::<CrosstermEvent>();

        // Empty queue returns immediately without blocking.
        let t0 = Instant::now();
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert!(t0.elapsed() < Duration::from_millis(5));

        // Async recv wakes immediately on single keystroke without waiting for any tick.
        let tx_bg = tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let _ = tx_bg.send(CrosstermEvent::Key(KeyEvent::new(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
            )));
        });
        let t1 = Instant::now();
        let ev = tokio::time::timeout(Duration::from_millis(100), rx.recv())
            .await
            .expect("recv must wake immediately");
        assert!(matches!(
            ev,
            Some(CrosstermEvent::Key(KeyEvent {
                code: KeyCode::Char('a'),
                ..
            }))
        ));
        assert!(t1.elapsed() < Duration::from_millis(80));

        // Subsequent try_recv does not poison future async recv wakers.
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        let _ = tx.send(CrosstermEvent::Key(KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::NONE,
        )));
        let ev2 = tokio::time::timeout(Duration::from_millis(50), rx.recv())
            .await
            .expect("second recv must wake immediately after try_recv");
        assert!(matches!(
            ev2,
            Some(CrosstermEvent::Key(KeyEvent {
                code: KeyCode::Char('b'),
                ..
            }))
        ));

        // Dropping all senders reports clean EOF.
        drop(tx);
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn next_ui_deadline_returns_none_when_idle_and_earliest_when_active() {
        let (mut app, mut ui) = make_test_app_and_ui();
        let now = Instant::now();

        // Completely idle: no spinner, no running task, no toasts -> None (0 wakeups/sec).
        assert_eq!(next_ui_deadline(&app, &ui, now), None);

        // Syncing active -> 120ms spinner deadline.
        app.syncing = true;
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + SPINNER_TICK_INTERVAL)
        );
        app.syncing = false;

        // Running background task -> 120ms spinner deadline.
        ui.tasks.begin("Loading issues");
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + SPINNER_TICK_INTERVAL)
        );
        ui.tasks.finish("Loading issues", None);
        assert_eq!(next_ui_deadline(&app, &ui, now), None);

        // Toast active while otherwise idle -> exact toast expiry deadline.
        let toast_expiry = now + Duration::from_secs(4);
        ui.toasts.push(crate::ui::toast::Toast {
            message: "Saved".to_string(),
            kind: crate::ui::toast::ToastKind::Success,
            created: now,
            ttl: Duration::from_secs(4),
        });
        assert_eq!(next_ui_deadline(&app, &ui, now), Some(toast_expiry));

        // Both spinner (120ms) and toast (4s) active -> earliest deadline (spinner).
        app.syncing = true;
        assert_eq!(
            next_ui_deadline(&app, &ui, now),
            Some(now + SPINNER_TICK_INTERVAL)
        );

        // Toast expiring sooner than 120ms wins over spinner.
        let soon_expiry = now + Duration::from_millis(40);
        ui.toasts.push(crate::ui::toast::Toast {
            message: "Urgent".to_string(),
            kind: crate::ui::toast::ToastKind::Info,
            created: now,
            ttl: Duration::from_millis(40),
        });
        assert_eq!(next_ui_deadline(&app, &ui, now), Some(soon_expiry));
        let _ = app.sync_ctrl.request(SyncCommand::Shutdown);
    }

    #[tokio::test]
    async fn layout_snapshot_is_copy_and_detects_layout_changes() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<LayoutSnapshot>();

        let (app, mut ui) = make_test_app_and_ui();
        let snap1 = LayoutSnapshot::capture(&ui);
        let snap1_copy = snap1;
        assert_eq!(snap1, snap1_copy);

        ui.active_tab = ui::app::WorkspaceTab::Confluence;
        let snap2 = LayoutSnapshot::capture(&ui);
        assert_ne!(snap1, snap2);

        ui.confluence_ui.toc_open = true;
        let snap3 = LayoutSnapshot::capture(&ui);
        assert_ne!(snap2, snap3);

        ui.push_overlay(Overlay::Help);
        let snap4 = LayoutSnapshot::capture(&ui);
        assert_ne!(snap3, snap4);
        assert_eq!(snap4.top_overlay, Some(ui::overlays::OverlayKind::Help));

        ui.nav_width_override = Some(32);
        let snap5 = LayoutSnapshot::capture(&ui);
        assert_ne!(snap4, snap5);

        let _ = app.sync_ctrl.request(SyncCommand::Shutdown);
    }
}
