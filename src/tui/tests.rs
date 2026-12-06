use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bitefoundry_media::pixel_layer::{parse_pixel_key, PixelLayerTracker};
use bitefoundry_tui_chrome::{event_invalidates_hitmap, WHICH_KEY_TIMEOUT};
use ratatui::{
    buffer::{Buffer, CellDiffOption},
    crossterm::event::{
        Event as CrosstermEvent, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent,
        MouseEventKind,
    },
    layout::Rect,
};
use tokio::sync::mpsc;

use super::pixel::{
    current_pending_pixel_graphic, pixel_graphics_allowed_for_overlays, PixelDecodeMsg,
    PixelPreviewRuntime,
};
use super::*;
use crate::{
    img_preview::{
        ActivePixelGraphic, RenderedTerminalImage, TerminalGraphicsCaps, TerminalImageProtocol,
    },
    models::AttachmentItem,
    ui::overlays::image_preview::ImagePreviewOverlay,
};

fn make_test_app_and_ui() -> (AppState, UiState) {
    let cfg = AppConfig::default();
    let auth = AuthManager::new("test");
    let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (core_tx, _) = mpsc::unbounded_channel();
    let sync_ctrl = sync::spawn_sync_engine(cfg.clone(), client.clone(), storage.clone(), core_tx);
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
    rendered.pixel_payload = pixel_payload.map(Into::into);
    rendered
}

#[tokio::test]
async fn preview_protocol_click_and_settings_survive_resize() {
    use crate::ui::{
        hitmap::{ButtonId, HitTarget},
        overlays::settings::SettingsCommand,
    };

    let (mut app, mut ui) = make_test_app_and_ui();
    let dir = tempfile::tempdir().unwrap();
    app.config_path_override = Some(dir.path().join("config.toml"));
    app.config.image_protocol = ImageProtocolPreference::Auto;
    let att = AttachmentItem {
        filename: "image.png".into(),
        mime_type: "image/png".into(),
        ..Default::default()
    };
    let mut ov = ImagePreviewOverlay::from_attachments("ATL-9", &[att], None).unwrap();
    ov.cycle_protocol();
    ui.push_overlay(Overlay::ImagePreview(ov));
    ui.hitmap.add(
        Rect::new(2, 2, 1, 1),
        HitTarget::Button(ButtonId::OverlayImageProtocol),
    );
    action::dispatch(Action::MouseClick { row: 2, col: 2 }, &mut app, &mut ui);
    assert_eq!(ui.graphics_caps.protocol, TerminalImageProtocol::Kitty);
    assert!(
        matches!(ui.overlays.last(), Some(Overlay::ImagePreview(ov)) if ov.protocol == TerminalImageProtocol::Kitty)
    );

    action::dispatch(Action::OpenSettings, &mut app, &mut ui);
    action::apply_settings_command(SettingsCommand::CycleImageProtocol, &mut app, &mut ui);
    action::dispatch(Action::CloseOverlay, &mut app, &mut ui);
    let mut rt = PixelPreviewRuntime::new();
    handle_terminal_event(
        CrosstermEvent::Resize(120, 40),
        &mut app,
        &mut ui,
        &mut rt,
        &mut false,
    );
    rt.sync_overlay_state(&mut app, &mut ui);
    assert_eq!(ui.graphics_caps.protocol, TerminalImageProtocol::ITerm2);
    assert!(
        matches!(ui.overlays.last(), Some(Overlay::ImagePreview(ov)) if ov.graphics_caps() == ui.graphics_caps)
    );
}

#[tokio::test]
async fn pixel_runtime_tracks_pending_overlay_and_syncs_eviction() {
    let (mut app, mut ui) = make_test_app_and_ui();
    let caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Kitty,
        cell_px: (8, 16),
        cell_px_exact: true,
    };
    ui.graphics_caps = caps;
    let mut rt = PixelPreviewRuntime::new();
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
            rendered: Some(Ok(make_stub_rendered_image(
                640,
                360,
                40,
                12,
                TerminalImageProtocol::Kitty,
                Vec::new(),
                Some("\x1b_Gf=100,a=T,q=2,i=4242,c=40,r=12,C=1,m=0;AA==\x1b\\".into()),
            ))),
        },
    );

    assert!(rt.raw_cache.contains_key("att-9"));
    let pending = current_pending_pixel_graphic(area, &app, &ui)
        .expect("pending pixel graphic should resolve from cache");
    assert_eq!(pending.cache_key, cache_key);
    assert_eq!(pending.protocol, TerminalImageProtocol::Kitty);

    ui.pop_overlay();
    assert!(current_pending_pixel_graphic(area, &app, &ui).is_none());

    // A theme switch drops theme-baked decoded pixels but keeps raw bytes for re-decode.
    let dir = tempfile::tempdir().unwrap();
    app.config_path_override = Some(dir.path().join("config.toml"));
    assert!(app.image_cache.contains_key(&cache_key));
    action::apply_settings_command(
        crate::ui::overlays::settings::SettingsCommand::CycleColorTheme,
        &mut app,
        &mut ui,
    );
    assert!(!app.image_cache.contains_key(&cache_key));
    assert!(rt.raw_cache.contains_key("att-9"));

    let _ = app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn pixel_html_sniff_completion_clears_in_flight_without_error() {
    let (mut app, mut ui) = make_test_app_and_ui();
    let mut rt = PixelPreviewRuntime::new();
    let att = AttachmentItem {
        id: "att-h".into(),
        filename: "page.png".into(),
        mime_type: "image/png".into(),
        ..Default::default()
    };
    let ov = ImagePreviewOverlay::from_attachments("ATL-9", &[att], None).unwrap();
    ui.push_overlay(Overlay::ImagePreview(ov));
    rt.in_flight.insert("k".into());

    rt.handle_pixel_msg(
        &mut app,
        &mut ui,
        PixelDecodeMsg {
            cache_key: "k".into(),
            att_id: "att-h".into(),
            raw_bytes: None,
            rendered: None,
        },
    );

    assert!(
        !rt.in_flight.contains("k"),
        "a later reopen must fetch again"
    );
    assert!(matches!(ui.overlays.last(), Some(Overlay::ImagePreview(ov)) if ov.error.is_none()));
    assert!(app.image_cache.is_empty());
    let _ = app.sync_ctrl.request(SyncCommand::Shutdown);
}

fn hover_move_dirty(
    col: u16,
    row: u16,
    app: &mut AppState,
    ui: &mut UiState,
    rt: &mut PixelPreviewRuntime,
) -> bool {
    let mut dirty = false;
    let moved = CrosstermEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Moved,
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    });
    handle_terminal_event(moved, app, ui, rt, &mut dirty);
    dirty
}

#[tokio::test]
async fn hover_redraws_only_when_divider_or_detail_body_hover_changes() {
    use crate::ui::hitmap::{DividerId, HitTarget};

    let (mut app, mut ui) = make_test_app_and_ui();
    let mut rt = PixelPreviewRuntime::new();
    ui.active_tab = ui::app::WorkspaceTab::Issues;
    ui.issue_ui.detail_max_scroll = 5;
    ui.hitmap.add(
        Rect::new(38, 2, 2, 20),
        HitTarget::PaneDivider(DividerId::RightDrawer),
    );
    ui.hitmap
        .add(Rect::new(40, 2, 40, 20), HitTarget::DetailPane);
    // Scrollable body below the 2-row inspector header.
    ui.detail_body_rect = Rect::new(40, 4, 40, 18);

    let mut moved = |col, row| hover_move_dirty(col, row, &mut app, &mut ui, &mut rt);
    assert!(!moved(10, 10), "hovering plain space draws nothing new");
    assert!(moved(50, 10), "entering the body reveals the scrollbar");
    assert!(!moved(60, 12), "moving inside the body changes nothing");
    assert!(moved(50, 3), "the header row is outside the body");
    assert!(!moved(51, 2), "moving inside the header changes nothing");
    assert!(moved(38, 10), "entering a divider highlights it");
    assert!(
        !moved(39, 11),
        "moving along the same divider changes nothing"
    );
    assert!(moved(10, 10), "leaving the divider clears its highlight");

    let _ = app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[test]
fn test_vt_mouse_enable_and_disable_ansi_sequences() {
    let mut enable_buf = Vec::new();
    bitefoundry_tui_mouse::write_enable_mouse_any(&mut enable_buf).unwrap();
    assert_eq!(
        String::from_utf8(enable_buf).unwrap(),
        bitefoundry_tui_mouse::VT_ENABLE_MOUSE_ANY
    );

    let mut disable_buf = Vec::new();
    bitefoundry_tui_mouse::write_disable_mouse(&mut disable_buf).unwrap();
    assert_eq!(
        String::from_utf8(disable_buf).unwrap(),
        bitefoundry_tui_mouse::VT_DISABLE_MOUSE
    );
}

#[test]
fn test_parse_pixel_key_and_pixel_layer_tracker_erase_transitions() {
    assert_eq!(
        parse_pixel_key("att-1:80x120:sixel#crop:2,10,60,20").as_tuple(),
        ("att-1:80x120:sixel", Some((2, 10, 60, 20)))
    );
    assert_eq!(
        parse_pixel_key("att-1:80x120:sixel").as_tuple(),
        ("att-1:80x120:sixel", None)
    );

    let mut tracker = PixelLayerTracker::new();
    let img_a = ActivePixelGraphic {
        cache_key: "att-1:80x120:sixel#crop:0,0,60,20".into(),
        rect: Rect::new(10, 4, 60, 20),
        protocol: TerminalImageProtocol::Sixel,
        cols: 60,
        rows: 20,
        payload_len: 4096,
    };
    tracker.commit(vec![img_a.clone()], (120, 36));

    let same = tracker.plan_transition(std::slice::from_ref(&img_a), (120, 36));
    assert!(!same.erase_and_redraw);
    assert!(!same.emit_desired);

    let scrolled = ActivePixelGraphic {
        cache_key: "att-1:80x120:sixel#crop:0,4,60,20".into(),
        ..img_a.clone()
    };
    let crop_plan = tracker.plan_transition(&[scrolled], (120, 36));
    assert!(!crop_plan.erase_and_redraw);
    assert!(crop_plan.emit_desired);

    let close_plan = tracker.plan_transition(&[], (120, 36));
    assert!(close_plan.erase_and_redraw);
    assert_eq!(close_plan.erase_rects, vec![img_a.rect]);
    assert!(!close_plan.emit_desired);

    let resize_plan = tracker.plan_transition(&[img_a], (130, 36));
    assert!(resize_plan.erase_and_redraw);
    assert!(resize_plan.emit_desired);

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
fn pixel_erase_repaint_covers_cjk_guard_and_erase_margin_only() {
    let prev = Buffer::with_lines([
        "header line ",
        "한글text1234",
        "body content",
        "footer bar  ",
        "status line ",
        "last row    ",
    ]);
    let mut next = prev.clone();
    assert!(prev.diff(&next).is_empty());

    mark_always_update_rects(&mut next, &[Rect::new(3, 1, 5, 2)]);

    // Graphic at x=3..8, y=1..3. The terminal erase clears two extra columns and rows, and
    // the repaint adds one left column for a split CJK cell: x=2..=9, y=1..=4.
    for y in 0..6u16 {
        for x in 0..12u16 {
            let forced = next[(x, y)].diff_option == CellDiffOption::AlwaysUpdate;
            let inside = (2..=9).contains(&x) && (1..=4).contains(&y);
            assert_eq!(forced, inside, "cell ({x}, {y})");
        }
    }
    let diff = prev.diff(&next);
    for (x, y) in [(2, 1), (4, 1), (9, 2), (3, 3), (9, 4)] {
        assert!(
            diff.iter().any(|&(dx, dy, _)| (dx, dy) == (x, y)),
            "({x}, {y}) not repainted"
        );
    }
}

#[test]
fn event_invalidates_hitmap_for_clicks_scrolls_and_resizes() {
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
    let (tx, mut rx) = mpsc::unbounded_channel::<CrosstermEvent>();

    let t0 = Instant::now();
    assert!(matches!(
        rx.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    assert!(t0.elapsed() < Duration::from_millis(5));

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

    drop(tx);
    assert!(rx.recv().await.is_none());
}

#[tokio::test]
async fn next_ui_deadline_returns_none_when_idle_and_earliest_when_active() {
    let (mut app, mut ui) = make_test_app_and_ui();
    let now = Instant::now();

    assert_eq!(next_ui_deadline(&app, &ui, now), None);

    app.syncing = true;
    assert_eq!(
        next_ui_deadline(&app, &ui, now),
        Some(now + SPINNER_TICK_INTERVAL)
    );
    app.syncing = false;

    ui.tasks.begin("Loading issues");
    assert_eq!(
        next_ui_deadline(&app, &ui, now),
        Some(now + SPINNER_TICK_INTERVAL)
    );
    ui.tasks.finish("Loading issues", None);
    assert_eq!(next_ui_deadline(&app, &ui, now), None);

    let toast_expiry = now + Duration::from_secs(4);
    ui.toasts.push(crate::ui::toast::Toast {
        message: "Saved".to_string(),
        kind: crate::ui::toast::ToastKind::Success,
        created: now,
        ttl: Duration::from_secs(4),
    });
    assert_eq!(next_ui_deadline(&app, &ui, now), Some(toast_expiry));

    app.syncing = true;
    assert_eq!(
        next_ui_deadline(&app, &ui, now),
        Some(now + SPINNER_TICK_INTERVAL)
    );

    let soon_expiry = now + Duration::from_millis(40);
    ui.toasts.push(crate::ui::toast::Toast {
        message: "Urgent".to_string(),
        kind: crate::ui::toast::ToastKind::Info,
        created: now,
        ttl: Duration::from_millis(40),
    });
    assert_eq!(next_ui_deadline(&app, &ui, now), Some(soon_expiry));

    app.syncing = false;
    ui.toasts.clear();
    assert_eq!(next_ui_deadline(&app, &ui, now), None);
    let leader = bitefoundry_tui_chrome::LeaderState::new('g', now);
    ui.leader = Some(leader);
    assert_eq!(
        next_ui_deadline(&app, &ui, now),
        Some(leader.expiry(WHICH_KEY_TIMEOUT))
    );
    ui.leader = None;
    assert_eq!(next_ui_deadline(&app, &ui, now), None);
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

    ui.zoomed_pane = Some(ui::app::PaneFocus::Main);
    let snap6 = LayoutSnapshot::capture(&ui);
    assert_ne!(snap5, snap6);
    assert_eq!(snap6.zoomed_pane, Some(ui::app::PaneFocus::Main));

    ui.leader = Some(bitefoundry_tui_chrome::LeaderState::new(
        'g',
        Instant::now(),
    ));
    let snap7 = LayoutSnapshot::capture(&ui);
    assert_ne!(snap6, snap7);
    assert_eq!(snap7.leader, Some('g'));

    let _ = app.sync_ctrl.request(SyncCommand::Shutdown);
}

#[tokio::test]
async fn item_drag_sets_dirty_on_mouse_drag_and_mouse_up() {
    use crate::models::{IssueStatus, IssueSummary, StatusCategory};
    use crate::ui::hitmap::HitTarget;

    let (mut app, mut ui) = make_test_app_and_ui();
    app.board_issues.push(IssueSummary {
        key: "ATL-7".into(),
        project_key: "ATL".into(),
        summary: "Drag gate test".into(),
        status: IssueStatus {
            id: "1".into(),
            name: "To Do".into(),
            category: StatusCategory::Todo,
        },
        ..Default::default()
    });
    ui.active_tab = ui::app::WorkspaceTab::Board;
    ui.hitmap
        .add(Rect::new(2, 4, 24, 10), HitTarget::KanbanColumn(0));
    ui.hitmap.add(
        Rect::new(3, 6, 22, 4),
        HitTarget::KanbanCard { col: 0, row: 0 },
    );
    ui.hitmap
        .add(Rect::new(28, 4, 24, 10), HitTarget::KanbanColumn(1));

    let mut pixel_rt = PixelPreviewRuntime::new();
    let mut dirty = false;

    let down = CrosstermEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 6,
        row: 7,
        modifiers: KeyModifiers::NONE,
    });
    handle_terminal_event(down, &mut app, &mut ui, &mut pixel_rt, &mut dirty);
    assert!(ui.item_drag.is_pending());

    // Drag must mark dirty=true because ui.item_drag.is_engaged() is included in the gate.
    dirty = false;
    let drag = CrosstermEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 32,
        row: 7,
        modifiers: KeyModifiers::NONE,
    });
    handle_terminal_event(drag, &mut app, &mut ui, &mut pixel_rt, &mut dirty);
    assert!(ui.item_drag.is_active());
    assert!(dirty, "MouseDrag during item_drag must mark dirty=true");

    // Release must also mark dirty=true and request immediate redraw.
    dirty = false;
    let up = CrosstermEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 32,
        row: 7,
        modifiers: KeyModifiers::NONE,
    });
    let outcome = handle_terminal_event(up, &mut app, &mut ui, &mut pixel_rt, &mut dirty);
    assert!(dirty, "MouseUp ending item_drag must mark dirty=true");
    assert_eq!(outcome, TermEventOutcome::RedrawNow);
    assert!(ui.item_drag.is_idle());

    let _ = app.sync_ctrl.request(SyncCommand::Shutdown);
}
