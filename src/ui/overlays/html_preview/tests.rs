use super::*;
use crate::{
    atlassian::AtlassianClient,
    auth::AuthManager,
    config::{AppConfig, Persona},
    img_preview::TerminalGraphicsCaps,
    models::PageDetail,
    storage::Storage,
    sync,
    ui::{
        app::{AppState, UiState},
        hitmap::HitMap,
    },
};
use ratatui::{backend::TestBackend, Terminal};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

fn make_test_app_and_ui() -> (
    AppState,
    UiState,
    mpsc::UnboundedReceiver<crate::ui::app::UiMsg>,
) {
    let cfg = AppConfig {
        site_url: "https://acme.atlassian.net".into(),
        ..Default::default()
    };
    let auth = AuthManager::new("test");
    let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (core_tx, _) = mpsc::unbounded_channel();
    let sync_ctrl = sync::spawn_sync_engine(cfg.clone(), client.clone(), storage.clone(), core_tx);
    let (ui_tx, ui_rx) = mpsc::unbounded_channel();
    let app = AppState::new_with_persona(
        cfg.clone(),
        Persona::Confluence,
        auth,
        client,
        storage,
        sync_ctrl,
        ui_tx,
    );
    let ui = UiState::from_config_with_persona(&cfg, Persona::Confluence);
    (app, ui, ui_rx)
}

fn render_overlay_text(
    ov: &mut HtmlPreviewOverlay,
    app: &AppState,
    ui: &mut UiState,
    width: u16,
    height: u16,
) -> (String, HitMap) {
    let mut hitmap = HitMap::new();
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    ui.pending_pixel_graphics.clear();
    terminal
        .draw(|f| ov.draw(f, f.area(), app, ui, &mut hitmap))
        .unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    (text, hitmap)
}

#[tokio::test]
async fn button_onclick_tab_activate_and_click_at_mutate_dom() {
    let (app, mut ui, _rx) = make_test_app_and_ui();
    let html = r#"
        <h1>Interactive Counter</h1>
        <p id="status">Count: 0</p>
        <button id="inc" onclick="window.__c = (window.__c || 0) + 1; document.getElementById('status').textContent = 'Count: ' + window.__c;">Increment</button>
    "#;
    let mut ov = HtmlPreviewOverlay::new("Counter Demo", html);
    assert!(
        ov.is_js_active(),
        "inline onclick must spin up QuickJS on demand"
    );

    // Initial render populates last_content_rect and control hit coordinates
    let (screen0, hitmap) = render_overlay_text(&mut ov, &app, &mut ui, 90, 24);
    assert!(
        screen0.contains("Count: 0"),
        "expected initial DOM:\n{screen0}"
    );
    assert!(
        screen0.contains("[ Increment ]"),
        "expected button:\n{screen0}"
    );
    assert!(!hitmap.is_empty());

    // Tab to focus the button and press Space to activate -> Count: 1
    assert_eq!(ov.handle(&Action::NextField), OverlayOutcome::Handled);
    assert_eq!(ov.handle(&Action::Input(' ')), OverlayOutcome::Handled);
    let (screen1, _) = render_overlay_text(&mut ov, &app, &mut ui, 90, 24);
    assert!(
        screen1.contains("Count: 1"),
        "expected Count: 1 after Tab+Space:\n{screen1}"
    );

    // Mouse click directly on the button's screen coordinates -> Count: 2
    let (btn_line, btn_col) = {
        let content_w = ov.last_content_rect.width;
        let sess = ov.session_mut().unwrap();
        let theme = theme_to_html_theme(&ui.theme);
        let r = sess.render(content_w, &theme, false);
        let ctrl = &r.controls[0];
        (ctrl.line as u16, ctrl.col_start + 1)
    };
    let screen_row = ov.last_content_rect.y + btn_line.saturating_sub(ov.last_scroll_y);
    let screen_col = ov.last_content_rect.x + btn_col;
    assert!(ov.handle_mouse_click(screen_row, screen_col));

    let (screen2, _) = render_overlay_text(&mut ov, &app, &mut ui, 90, 24);
    assert!(
        screen2.contains("Count: 2"),
        "expected Count: 2 after click_at:\n{screen2}"
    );
}

#[tokio::test]
async fn static_html_has_zero_js_and_toggles_raw_mode_and_text_input() {
    let (app, mut ui, _rx) = make_test_app_and_ui();
    let html = r#"
        <form action="/save">
          <input type="text" name="note" value="hi" />
          <details><summary>More Info</summary><p>Hidden Secret</p></details>
        </form>
    "#;
    let mut ov = HtmlPreviewOverlay::new("Static Form", html);
    assert!(!ov.is_js_active(), "static HTML must allocate 0 MB QuickJS");

    let (screen0, _) = render_overlay_text(&mut ov, &app, &mut ui, 90, 24);
    assert!(!screen0.contains("Hidden Secret"));
    assert!(screen0.contains("Static (0 MB JS)"));

    // Focus text input, activate, type, backspace, finish editing
    ov.handle(&Action::NextField);
    ov.handle(&Action::Activate);
    assert!(ov.is_editing_input());
    ov.handle(&Action::Input('!'));
    ov.handle(&Action::Backspace);
    ov.handle(&Action::Input('2'));
    ov.handle(&Action::Submit);
    assert!(!ov.is_editing_input());

    // Focus details summary and press Enter to expand
    ov.handle(&Action::NextField);
    ov.handle(&Action::Activate);
    let (screen1, _) = render_overlay_text(&mut ov, &app, &mut ui, 90, 24);
    assert!(screen1.contains("Hidden Secret"));

    // Press `m` to toggle Raw HTML mode
    ov.handle(&Action::Input('m'));
    assert!(ov.is_raw_mode());
    let (raw_screen, _) = render_overlay_text(&mut ov, &app, &mut ui, 90, 24);
    assert!(
        raw_screen.contains("<form action=\"/save\">"),
        "expected raw tags:\n{raw_screen}"
    );
    assert!(raw_screen.contains("[m: Raw]"));

    // Press `m` again to return to Rendered mode
    ov.handle(&Action::Input('m'));
    assert!(!ov.is_raw_mode());

    // Press `q` to close
    assert_eq!(ov.handle(&Action::Input('q')), OverlayOutcome::Close);
}

#[tokio::test]
async fn press_o_serves_html_natively_over_localhost_axum() {
    let (mut app, mut ui, mut ui_rx) = make_test_app_and_ui();
    let html = "<h1>Atlassian Local Serve</h1><p>Interactive body</p>";
    let mut ov = HtmlPreviewOverlay::new("Serve Test", html);

    assert_eq!(ov.handle(&Action::Input('o')), OverlayOutcome::Handled);
    let cmds = ov.take_pending_commands();
    assert_eq!(cmds.len(), 1);
    let (title, raw_html) = match &cmds[0] {
        HtmlPreviewCommand::ServeInBrowser { title, html } => (title.clone(), html.clone()),
        other => panic!("expected ServeInBrowser, got {other:?}"),
    };

    app.request_serve_html_in_browser(&mut ui, title, raw_html);
    let msg = tokio::time::timeout(std::time::Duration::from_secs(5), ui_rx.recv())
        .await
        .expect("HtmlServed timed out")
        .expect("ui_rx closed");
    app.handle_ui_msg(&mut ui, msg);

    let url = app
        .last_served_html_url
        .clone()
        .expect("expected served localhost URL");
    assert!(url.starts_with("http://127.0.0.1:"));
    assert!(url.contains("/view/"));

    // Fetch the served document over TCP to verify HTTP 200 + HTML payload
    let without_scheme = url.strip_prefix("http://").unwrap();
    let (host_port, path) = without_scheme.split_once('/').unwrap();
    let mut stream = TcpStream::connect(host_port).await.unwrap();
    let req = format!("GET /{path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).await.unwrap();
    assert!(
        resp.starts_with("HTTP/1.1 200 OK"),
        "unexpected response: {resp}"
    );
    assert!(resp.contains("<h1>Atlassian Local Serve</h1>"));
    app.html_server.shutdown();
}

#[test]
fn page_detail_to_html_normalizes_confluence_storage_xhtml_with_zero_leaks() {
    let mut page = PageDetail::default();
    page.summary.title = "Architecture Spec".into();
    page.body_representation = "storage".into();
    page.body_raw = r#"
        <style>@media (max-width: 600px) { .secret-css { color: red; } }</style>
        <script>const SECRET_JS = 42;</script>
        <ac:parameter ac:name="orphan">SECRET_ORPHAN_PARAM</ac:parameter>
        <p>Main body paragraph.</p>
        <ac:structured-macro ac:name="info">
            <ac:parameter ac:name="title">Heads Up</ac:parameter>
            <ac:rich-text-body><p>Important notice</p></ac:rich-text-body>
        </ac:structured-macro>
        <ac:structured-macro ac:name="code">
            <ac:parameter ac:name="language">rust</ac:parameter>
            <ac:plain-text-body><![CDATA[fn main() { println!("ok"); }]]></ac:plain-text-body>
        </ac:structured-macro>
        <ac:structured-macro ac:name="expand">
            <ac:parameter ac:name="title">More Details</ac:parameter>
            <ac:rich-text-body><p>Expanded copy</p></ac:rich-text-body>
        </ac:structured-macro>
        <ac:structured-macro ac:name="html">
            <ac:parameter ac:name="sanitize">false</ac:parameter>
            <ac:plain-text-body><![CDATA[<div class="embedded"><style>.inner-css-leak{display:none}</style><p>Unwrapped Embedded Content</p></div>]]></ac:plain-text-body>
        </ac:structured-macro>
        <ac:structured-macro ac:name="mermaid">
            <ac:parameter ac:name="theme">dark</ac:parameter>
            <ac:plain-text-body><![CDATA[graph TD; SECRET_MERMAID_CDATA --> END;]]></ac:plain-text-body>
        </ac:structured-macro>
    "#
    .into();

    let html = page_detail_to_html(&page);
    assert!(html.contains("<blockquote>"));
    assert!(html.contains("<pre><code class=\"language-rust\">"));
    assert!(html.contains("<details><summary>More Details</summary>"));
    assert!(html.contains("Unwrapped Embedded Content"));
    assert!(!html.contains("<ac:parameter"));
    assert!(!html.contains("SECRET_ORPHAN_PARAM"));
    assert!(!html.contains("SECRET_MERMAID_CDATA"));

    let mut sess = HtmlViewSession::new(Some(page.summary.title.clone()), html.clone());
    let theme = HtmlTheme::dark();
    let rendered = sess.render(90, &theme, false);
    let visible_text: String = rendered
        .lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        visible_text.contains("Main body paragraph."),
        "missing main body in rendered output:\nHTML:\n{html}\nVISIBLE:\n{visible_text}"
    );
    assert!(visible_text.contains("Heads Up"));
    assert!(visible_text.contains("Important notice"));
    assert!(visible_text.contains("Unwrapped Embedded Content"));
    assert!(visible_text.contains("[◈ Diagram (mermaid) · Press o for Browser]"));

    for forbidden in [
        "secret-css",
        "SECRET_JS",
        "SECRET_ORPHAN_PARAM",
        "inner-css-leak",
        "SECRET_MERMAID_CDATA",
        "<ac:parameter",
        "ac:structured-macro",
    ] {
        assert!(
            !visible_text.contains(forbidden),
            "leaked `{forbidden}` into rendered HTML preview:\n{visible_text}"
        );
    }
}

#[tokio::test]
async fn html_preview_inline_svg_renders_halfblocks_and_preserves_button_click_coordinates() {
    let (app, mut ui, _rx) = make_test_app_and_ui();
    ui.graphics_caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Halfblock,
        cell_px: (8, 16),
        cell_px_exact: true,
    };

    let html = r##"
        <h1>Vector Chart</h1>
        <p id="status">Clicked: 0</p>
        <svg width="160" height="80"><rect width="160" height="80" fill="#e11d48"/><circle cx="80" cy="40" r="24" fill="#38bdf8"/></svg>
        <button id="go" onclick="window.__hits = (window.__hits || 0) + 1; document.getElementById('status').textContent = 'Clicked: ' + window.__hits;">Run Action</button>
    "##;
    let mut ov = HtmlPreviewOverlay::new("SVG + Button", html);

    let (screen0, _) = render_overlay_text(&mut ov, &app, &mut ui, 90, 32);
    assert!(
        screen0.contains("Vector Chart"),
        "expected heading:\n{screen0}"
    );
    assert!(
        screen0.contains("Clicked: 0"),
        "expected initial status:\n{screen0}"
    );
    assert!(
        screen0.contains('▀'),
        "expected Halfblock `▀` glyphs for inline <svg> in reserved slot:\n{screen0}"
    );
    assert!(
        screen0.contains("[ Run Action ]"),
        "expected button below SVG:\n{screen0}"
    );

    // Verify the graphic slot exists and the button sits strictly below the SVG slot
    let (graphic_end, btn_line, btn_col) = {
        let content_w = ov.last_content_rect.width;
        let sess = ov.session_mut().unwrap();
        let theme = theme_to_html_theme(&ui.theme);
        let r = sess.render(content_w, &theme, false);
        assert_eq!(r.graphics.len(), 1, "expected 1 inline SVG graphic");
        let g = &r.graphics[0];
        assert!(g.line_count >= 3, "expected reserved slot lines >= 3");
        let ctrl = &r.controls[0];
        assert!(
            ctrl.line >= g.line_start + g.line_count,
            "button line {} must be below graphic slot {}..{}",
            ctrl.line,
            g.line_start,
            g.line_start + g.line_count
        );
        (
            g.line_start + g.line_count,
            ctrl.line as u16,
            ctrl.col_start + 1,
        )
    };
    assert!(graphic_end > 0);
    assert_eq!(ov.graphic_cache.len(), 1, "rendered SVG should be cached");

    // Click the button below the inline SVG via screen coordinates -> click_at hits button
    let screen_row = ov.last_content_rect.y + btn_line.saturating_sub(ov.last_scroll_y);
    let screen_col = ov.last_content_rect.x + btn_col;
    assert!(
        ov.handle_mouse_click(screen_row, screen_col),
        "click_at at ({btn_line}, {btn_col}) must hit <button> below inline SVG"
    );

    let (screen1, _) = render_overlay_text(&mut ov, &app, &mut ui, 90, 32);
    assert!(
        screen1.contains("Clicked: 1"),
        "expected button onclick to fire after clicking below SVG:\n{screen1}"
    );

    // A resize re-renders at the new width and drops the old-width entry.
    let _ = render_overlay_text(&mut ov, &app, &mut ui, 70, 32);
    let width = ov.last_content_rect.width;
    assert_eq!(
        ov.graphic_cache.len(),
        1,
        "old-width entry should be pruned"
    );
    assert!(ov.graphic_cache.keys().all(|&(_, w, _)| w == width));
}

#[tokio::test]
async fn html_preview_inline_svg_pixel_protocol_queues_pending_graphic_and_skips_cells() {
    let (app, mut ui, _rx) = make_test_app_and_ui();
    ui.graphics_caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Sixel,
        cell_px: (8, 16),
        cell_px_exact: true,
    };

    let html = r##"
        <h1>Pixel SVG</h1>
        <svg width="120" height="60"><rect width="120" height="60" fill="#16a34a"/></svg>
        <p>Caption below</p>
    "##;
    let mut ov = HtmlPreviewOverlay::new("Pixel SVG", html);

    let mut hitmap = HitMap::new();
    let backend = TestBackend::new(90, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    ui.pending_pixel_graphics.clear();
    let mut all_cells_skipped = false;
    terminal
        .draw(|f| {
            ov.draw(f, f.area(), &app, &mut ui, &mut hitmap);
            if let Some(pg) = ui.pending_pixel_graphics.first() {
                let buf = f.buffer_mut();
                all_cells_skipped = true;
                for y in pg.rect.top()..pg.rect.bottom() {
                    for x in pg.rect.left()..pg.rect.right() {
                        if buf[(x, y)].diff_option != ratatui::buffer::CellDiffOption::Skip {
                            all_cells_skipped = false;
                        }
                    }
                }
            }
        })
        .unwrap();

    assert_eq!(
        ui.pending_pixel_graphics.len(),
        1,
        "Sixel inline SVG should queue 1 pending pixel graphic"
    );
    let pg = &ui.pending_pixel_graphics[0];
    assert!(pg.cache_key.starts_with("html:"));
    assert_eq!(pg.protocol, TerminalImageProtocol::Sixel);
    assert!(pg
        .payload
        .as_deref()
        .is_some_and(|p| p.starts_with("\x1bP0;1;q\"1;1;")));
    assert!(pg.rect.width > 0 && pg.rect.height > 0);
    assert!(
        all_cells_skipped,
        "every pixel graphic cell in {:?} must be marked set_skip(true)",
        pg.rect
    );
}

#[tokio::test]
async fn html_preview_reuses_cropped_pixel_payload_while_the_crop_is_unchanged() {
    let (app, mut ui, _rx) = make_test_app_and_ui();
    ui.graphics_caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Sixel,
        cell_px: (8, 16),
        cell_px_exact: true,
    };
    // Taller than the viewport, so only a crop of the decoded image is visible.
    let html = r##"<svg width="120" height="1200"><rect width="120" height="1200" fill="#16a34a"/></svg>"##;
    let mut ov = HtmlPreviewOverlay::new("Tall SVG", html);

    let frame_payload = |ov: &mut HtmlPreviewOverlay, ui: &mut UiState| {
        render_overlay_text(ov, &app, ui, 90, 20);
        assert_eq!(ui.pending_pixel_graphics.len(), 1);
        Arc::clone(ui.pending_pixel_graphics[0].payload.as_ref().unwrap())
    };
    let first = frame_payload(&mut ov, &mut ui);
    let full = ov
        .graphic_cache
        .values()
        .next()
        .unwrap()
        .1
        .pixel_payload
        .clone();
    assert!(
        !full.is_some_and(|f| Arc::ptr_eq(&f, &first)),
        "the visible payload must be a crop"
    );

    let second = frame_payload(&mut ov, &mut ui);
    assert!(
        Arc::ptr_eq(&first, &second),
        "same crop must reuse the memoized payload"
    );
    assert_eq!(ov.crop_memo.len(), 1);

    ov.graphic_cache.clear();
    let third = frame_payload(&mut ov, &mut ui);
    assert!(
        !Arc::ptr_eq(&first, &third),
        "a new decode must not reuse the old crop"
    );
}
