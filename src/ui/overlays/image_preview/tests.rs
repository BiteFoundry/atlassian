use super::*;
use crate::{
    atlassian::AtlassianClient,
    auth::AuthManager,
    config::{AppConfig, Persona},
    img_preview::DecodedImageCache,
    storage::Storage,
    sync,
    ui::{
        app::UiState,
        hitmap::{HitMap, HitTarget},
    },
};
use ratatui::{backend::TestBackend, text::Line, Terminal};
use tokio::sync::mpsc;

fn sample_attachments() -> Vec<AttachmentItem> {
    vec![
        AttachmentItem {
            id: "1".into(),
            filename: "spec.pdf".into(),
            mime_type: "application/pdf".into(),
            size: 100,
            author_name: None,
            created_at: String::new(),
            content_url: String::new(),
            thumbnail_url: None,
        },
        AttachmentItem {
            id: "2".into(),
            filename: "shot1.png".into(),
            mime_type: "image/png".into(),
            size: 2048,
            author_name: None,
            created_at: String::new(),
            content_url: "https://acme.atlassian.net/att/2".into(),
            thumbnail_url: None,
        },
        AttachmentItem {
            id: "3".into(),
            filename: "shot2.jpg".into(),
            mime_type: "image/jpeg".into(),
            size: 15_360,
            author_name: None,
            created_at: String::new(),
            content_url: "https://acme.atlassian.net/att/3".into(),
            thumbnail_url: None,
        },
    ]
}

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
    lines: Vec<Line<'static>>,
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
async fn halfblock_loads_use_the_rendered_image_budget() {
    use crate::ui::app::UiMsg;

    let (mut app, mut ui) = make_test_app_and_ui();
    let image = |size| {
        make_stub_rendered_image(
            384,
            192,
            1,
            1,
            TerminalImageProtocol::Halfblock,
            vec![Line::raw("▀".repeat(size))],
            None,
        )
    };
    let size = image(128).approx_heap_bytes();
    app.image_cache = DecodedImageCache::with_limits(size * 2, 64);
    let mut overlay =
        ImagePreviewOverlay::from_attachments("ATL-1", &sample_attachments(), None).unwrap();
    overlay.protocol = TerminalImageProtocol::Halfblock;
    let area = Rect::new(0, 0, 140, 40);
    let fit = overlay.fit_box(area.width, area.height);
    let key = |id| {
        img_preview::preview_cache_key(
            id,
            fit.view_cols,
            fit.view_rows,
            fit.zoom_pct,
            overlay.cell_px,
            TerminalImageProtocol::Halfblock,
        )
    };
    for id in ["1", "2", "3"] {
        app.handle_ui_msg(
            &mut ui,
            UiMsg::ImageLoaded {
                cache_key: key(id),
                rendered: Ok(image(128)),
            },
        );
    }
    assert_eq!(app.image_cache.total_bytes(), size * 2);
    assert!(!app.image_cache.contains_key(&key("1")));
    assert!(app.image_cache.contains_key(&key("3")));

    app.handle_ui_msg(
        &mut ui,
        UiMsg::ImageLoaded {
            cache_key: key("2"),
            rendered: Ok(image(4096)),
        },
    );
    assert_eq!(app.image_cache.len(), 1);
    assert!(app.image_cache.total_bytes() > app.image_cache.max_bytes());
    assert_eq!(overlay.lookup_cached(area, &app).unwrap().0, key("2"));
}

#[test]
fn filters_images_and_handles_zoom_fit_protocol_and_cycle() {
    let atts = sample_attachments();
    let mut overlay = ImagePreviewOverlay::from_attachments("ATL-1", &atts, Some(2))
        .unwrap()
        .with_graphics_caps(TerminalGraphicsCaps {
            protocol: TerminalImageProtocol::Kitty,
            cell_px: (8, 16),
            cell_px_exact: true,
        });
    assert_eq!(overlay.items.len(), 2);
    assert_eq!(overlay.current().unwrap().id, "3");
    assert!(overlay.fit_to_window);
    assert_eq!(overlay.protocol, TerminalImageProtocol::Kitty);

    assert_eq!(
        overlay.handle(&Action::Input('[')),
        OverlayOutcome::Dispatch(Action::LoadPreviewImage)
    );
    assert_eq!(overlay.current().unwrap().id, "2");

    // Zoom in / out / fit toggle / reset
    overlay.handle(&Action::Input('+'));
    assert_eq!(overlay.zoom_pct, 125);
    assert!(!overlay.fit_to_window);
    let fit_125 = overlay.fit_box(120, 40);

    overlay.handle(&Action::Input('0'));
    assert_eq!(overlay.zoom_pct, 100);
    assert!(overlay.fit_to_window);
    let fit_100 = overlay.fit_box(120, 40);
    assert_eq!(fit_125.view_cols, fit_100.view_cols);
    assert_eq!(fit_125.view_rows, fit_100.view_rows);
    assert!(fit_125.zoom_pct > fit_100.zoom_pct);
    assert!(fit_100.scrollable);

    // Verify zoom scales up to 300%
    for _ in 0..10 {
        overlay.handle(&Action::Input('+'));
    }
    assert_eq!(overlay.zoom_pct, 300);
    overlay.handle(&Action::Input('0'));
    assert_eq!(overlay.zoom_pct, 100);

    overlay.handle(&Action::Input('f'));
    assert_eq!(overlay.zoom_pct, 150);
    assert!(!overlay.fit_to_window);
    overlay.handle(&Action::Input('f'));
    assert_eq!(overlay.zoom_pct, 100);
    assert!(overlay.fit_to_window);

    overlay.handle(&Action::Input('-'));
    assert_eq!(overlay.zoom_pct, 75);

    // Protocol cycling (`p`)
    assert_eq!(
        overlay.handle(&Action::Input('p')),
        OverlayOutcome::Dispatch(Action::LoadPreviewImage)
    );
    assert_eq!(overlay.protocol, TerminalImageProtocol::ITerm2);
    assert!(overlay.protocol_overridden);

    overlay.handle(&Action::Input('p'));
    assert_eq!(overlay.protocol, TerminalImageProtocol::Sixel);
    overlay.handle(&Action::Input('p'));
    assert_eq!(overlay.protocol, TerminalImageProtocol::Halfblock);
    overlay.handle(&Action::Input('p'));
    assert_eq!(overlay.protocol, TerminalImageProtocol::Kitty);

    assert_eq!(
        overlay.handle(&Action::Input('d')),
        OverlayOutcome::Dispatch(Action::DownloadPreviewImage)
    );
    assert_eq!(
        overlay.handle(&Action::Input('o')),
        OverlayOutcome::Dispatch(Action::OpenInBrowser)
    );
    assert_eq!(overlay.handle(&Action::Input('v')), OverlayOutcome::Close);
}

#[tokio::test]
async fn draw_renders_protocol_badges_metadata_and_skips_active_pixel_cells() {
    let (mut app, ui) = make_test_app_and_ui();
    let atts = sample_attachments();
    let mut overlay = ImagePreviewOverlay::from_attachments("ATL-42", &atts, Some(1)).unwrap();
    let area = Rect::new(0, 0, 100, 30);

    for (proto, badge) in [
        (TerminalImageProtocol::Sixel, "[Sixel]"),
        (TerminalImageProtocol::Kitty, "[Kitty]"),
        (TerminalImageProtocol::ITerm2, "[iTerm2]"),
        (TerminalImageProtocol::Halfblock, "[Halfblock]"),
    ] {
        overlay.protocol = proto;
        overlay.active_pixel_graphic = None;
        let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
        let mut hitmap = HitMap::default();
        terminal
            .draw(|frame| {
                overlay.draw(frame, area, &app, &ui, &mut hitmap);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let top_row: String = (0..area.width).map(|x| buf[(x, 1)].symbol()).collect();
        let header_row: String = (0..area.width).map(|x| buf[(x, 2)].symbol()).collect();
        assert!(
            top_row.contains(badge),
            "expected {badge} in modal title row: {top_row}"
        );
        assert!(
            header_row.contains("shot1.png") && header_row.contains(badge),
            "expected filename and {badge} in metadata header row: {header_row}"
        );
    }

    // Insert a cached Sixel image and verify pending_pixel_graphic + cell skip behavior.
    let proto = TerminalImageProtocol::Sixel;
    overlay.protocol = proto;
    let cur = overlay.current().unwrap();
    let cache_key = overlay.preview_image_cache_key(cur, area.width, area.height);
    app.pixel_image_cache.insert(
        cache_key.clone(),
        make_stub_rendered_image(
            320,
            200,
            40,
            12,
            proto,
            Vec::new(),
            Some("\x1bP0;1;q\"1;1;10;10#0;2;100;0;0#0!10~\x1b\\".to_string()),
        ),
    );

    let pending = overlay
        .pending_pixel_graphic(area, &app)
        .expect("pending pixel graphic must be computed for cached Sixel image");
    assert_eq!(pending.cache_key, cache_key);
    assert_eq!(pending.protocol, proto);
    assert_eq!(pending.rect.width, 40);
    assert_eq!(pending.rect.height, 12);

    overlay.active_pixel_graphic =
        Some((pending.cache_key.clone(), pending.rect, pending.protocol));

    let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
    let mut hitmap = HitMap::default();
    let mut skipped_inside = 0usize;
    let mut unskipped_border = 0usize;
    terminal
        .draw(|frame| {
            let drawn_pending = overlay.draw_with_pending(frame, area, &app, &ui, &mut hitmap);
            assert_eq!(drawn_pending, Some(pending.clone()));
            let buf = frame.buffer_mut();
            for y in pending.rect.top()..pending.rect.bottom() {
                for x in pending.rect.left()..pending.rect.right() {
                    if buf[(x, y)].diff_option == ratatui::buffer::CellDiffOption::Skip {
                        skipped_inside += 1;
                    }
                }
            }
            let modal = ImagePreviewOverlay::modal_rect(area);
            if buf[(modal.x, modal.y)].diff_option != ratatui::buffer::CellDiffOption::Skip {
                unskipped_border += 1;
            }
        })
        .unwrap();

    assert_eq!(
        skipped_inside,
        (pending.rect.width as usize) * (pending.rect.height as usize)
    );
    assert_eq!(unskipped_border, 1);

    let _ = app.sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
}

#[tokio::test]
async fn tall_image_scrolls_clamps_renders_scrollbar_and_close_pill() {
    use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    let img: RgbaImage = ImageBuffer::from_fn(400, 2000, |x, y| {
        Rgba([((x * 255) / 400) as u8, ((y * 255) / 2000) as u8, 160, 255])
    });
    let mut buf = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img)
        .write_to(&mut buf, ImageFormat::Png)
        .unwrap();
    let png = buf.into_inner();

    let area = Rect::new(0, 0, 100, 30);
    let atts = sample_attachments();

    for proto in [
        TerminalImageProtocol::Halfblock,
        TerminalImageProtocol::Sixel,
    ] {
        let (mut app, ui) = make_test_app_and_ui();
        let caps = TerminalGraphicsCaps {
            protocol: proto,
            cell_px: (8, 16),
            cell_px_exact: true,
        };
        let mut overlay = ImagePreviewOverlay::from_attachments("ATL-99", &atts, Some(1))
            .unwrap()
            .with_graphics_caps(caps);
        let fit = overlay.fit_box(area.width, area.height);
        let rendered =
            img_preview::decode_and_render_for_protocol(&png, fit, (25, 25, 25), caps).unwrap();
        let cur = overlay.current().unwrap();
        let base_key = overlay.preview_image_cache_key(cur, area.width, area.height);
        let total_rows = if proto == TerminalImageProtocol::Halfblock {
            rendered.lines.len() as u16
        } else {
            rendered.rows
        };
        let (_, img_area, _) = ImagePreviewOverlay::content_areas(area);
        let expected_max_scroll = total_rows.saturating_sub(img_area.height);
        assert!(
            expected_max_scroll > 0,
            "expected scrollable tall image for {proto:?}"
        );

        if proto.is_pixel() {
            app.pixel_image_cache.insert(base_key.clone(), rendered);
        } else {
            app.image_cache.insert(base_key.clone(), rendered);
        }

        let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
        let mut hitmap = HitMap::new();
        let mut pg0 = None;
        terminal
            .draw(|frame| {
                pg0 = overlay.draw_with_pending(frame, area, &app, &ui, &mut hitmap);
            })
            .unwrap();

        // Modal registers OverlayBody and clickable [✕ Esc] close pill
        assert!(hitmap.region_of(HitTarget::OverlayBody).is_some());
        assert!(hitmap.region_of(HitTarget::OverlayClose).is_some());

        // Scrollbar column rendered on right-most column of img_area
        let sb_x = img_area.right() - 1;
        let has_sb = (img_area.top()..img_area.bottom()).any(|y| {
            !terminal.backend().buffer()[(sb_x, y)]
                .symbol()
                .trim()
                .is_empty()
        });
        assert!(has_sb, "expected scrollbar for tall {proto:?} image");

        if proto == TerminalImageProtocol::Sixel {
            let p = pg0.expect("expected Sixel pending graphic");
            assert!(
                p.cache_key.starts_with(&format!("{base_key}#crop:0,0,")),
                "unexpected crop key: {}",
                p.cache_key
            );
        }

        // Scroll down via j / wheel / PageDown / G and clamp in-place
        assert_eq!(overlay.handle(&Action::Input('j')), OverlayOutcome::Handled);
        assert_eq!(overlay.handle(&Action::ScrollDown), OverlayOutcome::Handled);
        assert_eq!(overlay.handle(&Action::GoBottom), OverlayOutcome::Handled);
        assert_eq!(overlay.scroll_y, u16::MAX);

        let mut pg_bottom = None;
        terminal
            .draw(|frame| {
                hitmap.clear();
                pg_bottom = overlay.draw_with_pending(frame, area, &app, &ui, &mut hitmap);
            })
            .unwrap();
        assert_eq!(overlay.scroll_y, expected_max_scroll);

        if proto == TerminalImageProtocol::Sixel {
            let p = pg_bottom.expect("expected Sixel pending graphic at bottom");
            assert!(p
                .cache_key
                .starts_with(&format!("{base_key}#crop:0,{expected_max_scroll},")));
        }

        // Wheel up responds immediately from clamped bottom
        overlay.handle(&Action::ScrollUp);
        assert_eq!(overlay.scroll_y, expected_max_scroll.saturating_sub(3));

        let _ = app.sync_ctrl.request(crate::sync::SyncCommand::Shutdown);
    }
}
