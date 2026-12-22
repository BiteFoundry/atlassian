use super::{navigation::switch_tab, *};
use crate::{
    atlassian::AtlassianClient,
    auth::AuthManager,
    config::{
        AppConfig, DensityMode, DraftStore, ImageProtocolPreference as ConfigImageProtocol,
        Persona, ThemePreset,
    },
    models::{
        AttachmentItem, IssueDetail, IssueSummary, PageDetail, PageSummary, SearchHitKind,
        SpaceSummary,
    },
    storage::Storage,
    sync,
    ui::{
        app::{AppState, PaneFocus, SiteKey, UiMsg, UiState, WorkspaceTab},
        hitmap::{ButtonId, HitTarget},
        keymap::Action,
        overlays::{
            context_menu::ContextMenuOverlay, image_preview::ImagePreviewOverlay,
            settings::SettingsOverlay, Overlay,
        },
    },
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc;

fn test_app_and_ui() -> (AppState, UiState, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = AppConfig {
        site_url: "https://acme.atlassian.net".into(),
        default_project: Some("ATL".into()),
        ..Default::default()
    };
    let auth = AuthManager::new("test");
    let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (core_tx, _) = mpsc::unbounded_channel();
    let sync_ctrl = sync::spawn_sync_engine(cfg.clone(), client.clone(), storage.clone(), core_tx);
    let (ui_tx, _) = mpsc::unbounded_channel();

    let mut app = AppState::new_with_persona(
        cfg.clone(),
        Persona::Jira,
        auth,
        client,
        storage,
        sync_ctrl,
        ui_tx,
    );
    app.config_path_override = Some(dir.path().join("config.toml"));
    app.drafts_path_override = Some(dir.path().join("drafts.json"));

    let mut issue = IssueSummary {
        key: "ATL-42".into(),
        project_key: "ATL".into(),
        summary: "Integrate overlays".into(),
        web_url: "https://acme.atlassian.net/browse/ATL-42".into(),
        ..Default::default()
    };
    issue.status.name = "To Do".into();
    app.board_issues.push(issue.clone());
    app.issues.push(issue.clone());
    app.active_issue = Some(IssueDetail {
        summary: issue,
        attachments: vec![
            AttachmentItem {
                id: "att-img".into(),
                filename: "arch.png".into(),
                mime_type: "image/png".into(),
                size: 1024,
                author_name: Some("Alice".into()),
                created_at: String::new(),
                content_url: "https://acme.atlassian.net/att/1".into(),
                thumbnail_url: None,
            },
            AttachmentItem {
                id: "att-pdf".into(),
                filename: "spec.pdf".into(),
                mime_type: "application/pdf".into(),
                size: 4096,
                author_name: Some("Bob".into()),
                created_at: String::new(),
                content_url: "https://acme.atlassian.net/att/2".into(),
                thumbnail_url: None,
            },
        ],
        ..Default::default()
    });
    app.spaces.push(SpaceSummary {
        id: "s1".into(),
        key: "ENG".into(),
        name: "Engineering".into(),
        ..Default::default()
    });
    app.active_page = Some(PageDetail {
        summary: PageSummary {
            id: "900".into(),
            space_key: "ENG".into(),
            title: "Design Doc".into(),
            version_number: 2,
            web_url: "https://acme.atlassian.net/wiki/pages/900".into(),
            ..Default::default()
        },
        body_markdown: "# Intro".into(),
        ..Default::default()
    });

    let ui = UiState::from_config_with_persona(&cfg, Persona::Jira);
    (app, ui, dir)
}

fn press(app: &mut AppState, ui: &mut UiState, code: KeyCode, mods: KeyModifiers) -> bool {
    let action = crate::ui::event::resolve_key_with_leader(KeyEvent::new(code, mods), ui)
        .expect("key should resolve");
    dispatch(action, app, ui)
}

#[tokio::test]
async fn search_bar_and_modals_dispatch_global_keys() {
    let (mut app, mut ui, _dir) = test_app_and_ui();
    let ctrl = KeyModifiers::CONTROL;
    for modal in [false, true] {
        for (index, digit) in ('1'..='6').enumerate() {
            switch_tab(WorkspaceTab::Search, &mut app, &mut ui);
            if modal {
                dispatch(Action::OpenHelp, &mut app, &mut ui);
            }
            assert!(!press(&mut app, &mut ui, KeyCode::Char(digit), ctrl));
            assert_eq!(ui.active_tab, WorkspaceTab::from_index(index));
            assert!(!ui.has_overlay());
        }
        switch_tab(WorkspaceTab::Search, &mut app, &mut ui);
        if modal {
            dispatch(Action::OpenSettings, &mut app, &mut ui);
        }
        press(&mut app, &mut ui, KeyCode::Char('p'), ctrl);
        press(&mut app, &mut ui, KeyCode::Tab, KeyModifiers::NONE);
        assert!(matches!(ui.overlays.last(), Some(Overlay::CommandPalette(p)) if p.selected == 1));
        assert!(!press(&mut app, &mut ui, KeyCode::Char('c'), ctrl));
        assert!(!ui.has_overlay());
    }
    assert_eq!(ui.focus, PaneFocus::SearchBar);
    assert!(press(&mut app, &mut ui, KeyCode::Char('c'), ctrl));
    press(&mut app, &mut ui, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(ui.focus, PaneFocus::Main);

    for action in [
        Action::OpenHelp,
        Action::OpenSettings,
        Action::OpenThemePicker,
    ] {
        dispatch(action, &mut app, &mut ui);
        assert!(ui.has_overlay());
        assert!(!press(&mut app, &mut ui, KeyCode::Char('c'), ctrl));
        assert!(!ui.has_overlay());
    }
    ui.push_overlay(Overlay::Confirm(
        crate::ui::overlays::confirm::ConfirmDialog::new("Continue?", None),
    ));
    assert!(!press(&mut app, &mut ui, KeyCode::Char('c'), ctrl));
    assert!(!ui.has_overlay());
}

#[tokio::test]
async fn help_scrolls_and_closes_from_advertised_keys() {
    let (mut app, mut ui, _dir) = test_app_and_ui();
    ui.term_height = 18;
    dispatch(Action::OpenHelp, &mut app, &mut ui);
    for (key, offset) in [
        (KeyCode::Down, 1),
        (KeyCode::Char('j'), 2),
        (KeyCode::Up, 1),
        (KeyCode::Char('k'), 0),
    ] {
        press(&mut app, &mut ui, key, KeyModifiers::NONE);
        assert_eq!(ui.help_scroll, offset);
    }
    press(&mut app, &mut ui, KeyCode::End, KeyModifiers::NONE);
    assert!(ui.help_scroll > 0);
    assert_eq!(ui.help_scroll, ui.help_max_scroll);
    press(&mut app, &mut ui, KeyCode::Home, KeyModifiers::NONE);
    assert_eq!(ui.help_scroll, 0);
    press(&mut app, &mut ui, KeyCode::Char('?'), KeyModifiers::NONE);
    assert!(!ui.has_overlay());
}

#[tokio::test]
async fn bracketed_paste_stays_on_one_line_in_inline_editors() {
    let (mut app, mut ui, _dir) = test_app_and_ui();
    let paste = Action::Paste("foo\r\nbar".into());

    ui.active_tab = WorkspaceTab::Issues;
    ui.issue_ui.local_filter_active = true;
    dispatch(paste.clone(), &mut app, &mut ui);
    assert_eq!(ui.issue_ui.local_filter.text, "foo bar");
    ui.issue_ui.local_filter_active = false;

    ui.focus = PaneFocus::JqlBar;
    ui.issue_ui.jql.clear();
    dispatch(paste.clone(), &mut app, &mut ui);
    assert_eq!(ui.issue_ui.jql.text, "foo bar");

    ui.active_tab = WorkspaceTab::Search;
    ui.focus = PaneFocus::SearchBar;
    dispatch(paste, &mut app, &mut ui);
    assert_eq!(ui.search_ui.query.text, "foo bar");
}

#[tokio::test]
async fn settings_overlay_mutates_live_ui_and_persists_config_toml() {
    let (mut app, mut ui, dir) = test_app_and_ui();
    dispatch(Action::OpenSettings, &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::Settings(_))));

    // Toggle notifications (row 0)
    dispatch(Action::Activate, &mut app, &mut ui);
    assert!(!app.config.notify);
    assert!(!ui.notify);

    // Toggle left sidebar (row 1)
    dispatch(Action::MoveDown, &mut app, &mut ui);
    dispatch(Action::Activate, &mut app, &mut ui);
    assert!(!app.config.show_nav_rail);
    assert!(!ui.show_nav_rail);

    // Toggle inline images (row 2)
    dispatch(Action::MoveDown, &mut app, &mut ui);
    dispatch(Action::Activate, &mut app, &mut ui);
    assert!(!app.config.inline_images);
    assert!(!ui.inline_images);

    // Cycle image protocol (row 3: Auto -> Kitty)
    dispatch(Action::MoveDown, &mut app, &mut ui);
    dispatch(Action::Activate, &mut app, &mut ui);
    assert_eq!(app.config.image_protocol, ConfigImageProtocol::Kitty);
    assert_eq!(
        ui.graphics_caps.protocol,
        crate::img_preview::TerminalImageProtocol::Kitty
    );

    // Toggle view density (row 4: Cozy -> Compact)
    dispatch(Action::MoveDown, &mut app, &mut ui);
    dispatch(Action::Activate, &mut app, &mut ui);
    assert_eq!(app.config.density, DensityMode::Compact);
    assert_eq!(ui.density, DensityMode::Compact);

    // Cycle color theme (row 5: Auto -> Dark -> Light)
    dispatch(Action::MoveDown, &mut app, &mut ui);
    dispatch(Action::Activate, &mut app, &mut ui);
    assert_eq!(app.config.theme, ThemePreset::Dark);
    dispatch(Action::Activate, &mut app, &mut ui);
    assert_eq!(app.config.theme, ThemePreset::Light);

    // Verify persisted config.toml round-trips all changes
    let saved = AppConfig::load_from(&dir.path().join("config.toml")).unwrap();
    assert!(!saved.notify);
    assert!(!saved.show_nav_rail);
    assert!(!saved.inline_images);
    assert_eq!(saved.image_protocol, ConfigImageProtocol::Kitty);
    assert_eq!(saved.density, DensityMode::Compact);
    assert_eq!(saved.theme, ThemePreset::Light);

    // Open keyboard shortcuts from Settings (row 7) closes Settings and opens Help
    dispatch(Action::MoveDown, &mut app, &mut ui); // Download folder (6)
    dispatch(Action::Activate, &mut app, &mut ui);
    dispatch(Action::MoveDown, &mut app, &mut ui); // Keyboard shortcuts (7)
    dispatch(Action::Activate, &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::Help)));
}

#[tokio::test]
async fn context_menu_and_attachments_overlays_dispatch_cleanly() {
    let (mut app, mut ui, _dir) = test_app_and_ui();

    // Open context menu via `.`
    dispatch(Action::OpenContextMenu, &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::ContextMenu(_))));

    // Select "Attachments" item (index 4 in JiraIssue menu) and activate
    if let Some(Overlay::ContextMenu(ov)) = ui.overlays.last_mut() {
        ov.select(4);
    }
    dispatch(Action::Activate, &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::Attachments(_))));

    // Activate row 0 (arch.png) -> closes Attachments and opens ImagePreview
    dispatch(Action::Activate, &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::ImagePreview(_))));
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(!ui.has_overlay());

    // Open attachments directly with `A`, press `u` -> opens PathInputOverlay
    dispatch(Action::OpenAttachments, &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::Attachments(_))));
    dispatch(Action::Input('u'), &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::PathInput(_))));
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
}

#[tokio::test]
async fn drafts_persist_on_close_restore_on_reopen_and_clear_on_submit() {
    let (mut app, mut ui, dir) = test_app_and_ui();

    // Comment draft lifecycle: preserved on submit failure, cleared only on API success
    dispatch(Action::OpenComment, &mut app, &mut ui);
    dispatch(Action::Paste("WIP comment draft".into()), &mut app, &mut ui);
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(!ui.has_overlay());
    let saved = DraftStore::load_from(&dir.path().join("drafts.json")).unwrap();
    assert_eq!(saved.get("comment:issue:ATL-42"), Some("WIP comment draft"));

    // Reopen restores draft
    dispatch(Action::OpenComment, &mut app, &mut ui);
    match ui.overlays.last() {
        Some(Overlay::Comment(ov)) => assert_eq!(ov.draft_text(), "WIP comment draft"),
        other => panic!("expected Comment overlay, got {other:?}"),
    }
    // Submit keeps draft until server confirms success
    dispatch(Action::Submit, &mut app, &mut ui);
    assert_eq!(
        app.drafts.get("comment:issue:ATL-42"),
        Some("WIP comment draft")
    );
    // API failure preserves the draft
    app.handle_ui_msg(
        &mut ui,
        UiMsg::CommentAdded {
            site_id: "default".into(),
            issue_key: Some("ATL-42".into()),
            page_id: None,
            optimistic_id: None,
            task_label: "Comment on ATL-42".into(),
            submitted_draft: Some((
                "comment:issue:ATL-42".into(),
                app.drafts.get("comment:issue:ATL-42").unwrap().into(),
            )),
            result: Err("HTTP 503".into()),
        },
    );
    assert_eq!(
        app.drafts.get("comment:issue:ATL-42"),
        Some("WIP comment draft")
    );
    // API success clears the draft
    app.handle_ui_msg(
        &mut ui,
        UiMsg::CommentAdded {
            site_id: "default".into(),
            issue_key: Some("ATL-42".into()),
            page_id: None,
            optimistic_id: None,
            task_label: "Comment on ATL-42".into(),
            submitted_draft: Some((
                "comment:issue:ATL-42".into(),
                app.drafts.get("comment:issue:ATL-42").unwrap().into(),
            )),
            result: Ok(()),
        },
    );
    assert!(app.drafts.get("comment:issue:ATL-42").is_none());

    // Issue form draft lifecycle
    dispatch(Action::NewItem, &mut app, &mut ui);
    dispatch(Action::Paste("Draft issue title".into()), &mut app, &mut ui);
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(app.drafts.get("issue:new:ATL").is_some());

    dispatch(Action::NewItem, &mut app, &mut ui);
    match ui.overlays.last() {
        Some(Overlay::IssueForm(ov)) => assert_eq!(ov.summary.text, "Draft issue title"),
        other => panic!("expected IssueForm overlay, got {other:?}"),
    }
    dispatch(Action::Submit, &mut app, &mut ui);
    assert!(app.drafts.get("issue:new:ATL").is_some());
    app.handle_ui_msg(
        &mut ui,
        UiMsg::IssueActionFailed {
            task_label: "Create issue".into(),
            error: "HTTP 500".into(),
        },
    );
    assert!(app.drafts.get("issue:new:ATL").is_some());
    let created_issue = app.active_issue.clone().unwrap();
    app.handle_ui_msg(
        &mut ui,
        UiMsg::IssueMutated {
            site_id: "default".into(),
            detail: created_issue,
            toast: "Created".into(),
            submitted_draft: Some((
                "issue:new:ATL".into(),
                app.drafts.get("issue:new:ATL").unwrap().into(),
            )),
        },
    );
    assert!(app.drafts.get("issue:new:ATL").is_none());

    // Confluence page form draft lifecycle
    ui.active_tab = WorkspaceTab::Confluence;
    dispatch(Action::NewItem, &mut app, &mut ui);
    dispatch(Action::Paste("Draft wiki title".into()), &mut app, &mut ui);
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(app.drafts.get("page:new:ENG:900").is_some());

    dispatch(Action::NewItem, &mut app, &mut ui);
    match ui.overlays.last() {
        Some(Overlay::PageForm(ov)) => assert_eq!(ov.title.text, "Draft wiki title"),
        other => panic!("expected PageForm overlay, got {other:?}"),
    }
    dispatch(Action::Submit, &mut app, &mut ui);
    assert!(app.drafts.get("page:new:ENG:900").is_some());
    app.handle_ui_msg(
        &mut ui,
        UiMsg::PageActionFailed {
            task_label: "Create page".into(),
            error: "HTTP 409 Conflict".into(),
        },
    );
    assert!(app.drafts.get("page:new:ENG:900").is_some());
    let created_page = app.active_page.clone().unwrap();
    app.handle_ui_msg(
        &mut ui,
        UiMsg::PageMutated {
            site_id: "default".into(),
            detail: created_page,
            toast: "Saved".into(),
            submitted_draft: Some((
                "page:new:ENG:900".into(),
                app.drafts.get("page:new:ENG:900").unwrap().into(),
            )),
        },
    );
    assert!(app.drafts.get("page:new:ENG:900").is_none());
}

#[tokio::test]
async fn links_overlay_href_toggle_and_file_picker_dispatch_cleanly() {
    let (mut app, mut ui, _dir) = test_app_and_ui();

    // Toggle inline href display with toast feedback
    assert!(!ui.show_hrefs);
    dispatch(Action::ToggleHrefDisplay, &mut app, &mut ui);
    assert!(ui.show_hrefs);
    assert!(!ui.toasts.is_empty());
    dispatch(Action::ToggleHrefDisplay, &mut app, &mut ui);
    assert!(!ui.show_hrefs);

    // Open Link Extractor (`u`) and verify extracted URLs from active issue
    dispatch(Action::OpenLinks, &mut app, &mut ui);
    match ui.overlays.last() {
        Some(Overlay::Links(ov)) => {
            assert_eq!(ov.source_label, "ATL-42");
            assert!(ov
                .items
                .iter()
                .any(|l| l.url == "https://acme.atlassian.net/browse/ATL-42"));
        }
        other => panic!("expected Links overlay, got {other:?}"),
    }
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(!ui.has_overlay());

    // Open File Picker (`Ctrl+F`) for active issue
    dispatch(Action::OpenFilePicker, &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::FilePicker(_))));
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(!ui.has_overlay());
}

#[tokio::test]
async fn html_preview_entry_points_pills_attachments_and_click_outside() {
    let (mut app, mut ui, _dir) = test_app_and_ui();

    // Confluence page with storage HTML + interactive button
    if let Some(page) = app.active_page.as_mut() {
        page.body_representation = "storage".into();
        page.body_raw = "<p id=\"msg\">Ready</p><button onclick=\"document.getElementById('msg').textContent='Clicked'\">Run</button>".into();
    }
    ui.active_tab = WorkspaceTab::Confluence;

    // Render Confluence tab and verify clickable `[H: HTML]` pill is registered in HitMap
    let backend = ratatui::backend::TestBackend::new(130, 36);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    let pill_rect = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::HtmlPreview))
        .expect("expected clickable [H: HTML] pill in Confluence view");
    dispatch(
        Action::MouseClick {
            row: pill_rect.y,
            col: pill_rect.x + 1,
        },
        &mut app,
        &mut ui,
    );
    match ui.overlays.last() {
        Some(Overlay::HtmlPreview(ov)) => {
            assert!(ov.is_js_active());
            assert!(ov.session().unwrap().raw_html().contains("Clicked"));
        }
        other => panic!("expected HtmlPreview overlay, got {other:?}"),
    }

    // Draw overlay so HitMap has OverlayBody, then click outside (0, 0) to close
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    dispatch(Action::MouseClick { row: 0, col: 0 }, &mut app, &mut ui);
    assert!(!ui.has_overlay(), "click outside should close HtmlPreview");

    // Switch to Issues tab, verify `[H: HTML]` pill and `H` shortcut open HtmlPreview
    ui.active_tab = WorkspaceTab::Issues;
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    assert!(
        ui.hitmap
            .region_of(HitTarget::Button(ButtonId::HtmlPreview))
            .is_some(),
        "expected clickable [H: HTML] pill in Jira Issue view"
    );
    dispatch(Action::OpenHtmlPreview, &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::HtmlPreview(_))));
    dispatch(Action::CloseOverlay, &mut app, &mut ui);

    // Attachments overlay `v` on `.html` attachment routes to HtmlPreview (NOT ImagePreview!)
    if let Some(issue) = app.active_issue.as_mut() {
        issue.attachments.push(AttachmentItem {
            id: "att-html".into(),
            filename: "dashboard.html".into(),
            mime_type: "text/html".into(),
            size: 512,
            author_name: Some("Alice".into()),
            created_at: String::new(),
            content_url: "https://acme.atlassian.net/att/html".into(),
            thumbnail_url: None,
        });
    }
    dispatch(Action::OpenAttachments, &mut app, &mut ui);
    if let Some(Overlay::Attachments(ov)) = ui.overlays.last_mut() {
        ov.select(2);
    }
    dispatch(Action::Input('v'), &mut app, &mut ui);
    assert!(
        matches!(ui.overlays.last(), Some(Overlay::HtmlPreview(_))),
        "pressing `v` on .html attachment must open HtmlPreview, not ImagePreview"
    );
}

#[tokio::test]
async fn load_preview_image_sniffs_html_bytes_and_auto_routes_to_html_preview() {
    use axum::{routing::get, Router};
    use tokio::net::TcpListener;

    let router = Router::new().route(
        "/fake-image.png",
        get(|| async {
            "<!DOCTYPE html><html><body><h1>SSO Login Gate</h1><button onclick=\"alert('ok')\">Continue</button></body></html>"
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base_url = format!("http://{addr}");

    let cfg = AppConfig {
        site_url: base_url.clone(),
        image_protocol: ConfigImageProtocol::Halfblock,
        ..Default::default()
    };
    let auth = AuthManager::with_credentials(
        "test",
        crate::auth::StoredCredentials::BearerPat {
            site_url: base_url.clone(),
            token: "test-token".into(),
            deployment: crate::config::DeploymentKind::Cloud,
        },
    );
    let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (core_tx, _) = mpsc::unbounded_channel();
    let sync_ctrl = sync::spawn_sync_engine(cfg.clone(), client.clone(), storage.clone(), core_tx);
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();

    let mut app = AppState::new_with_persona(
        cfg.clone(),
        Persona::Jira,
        auth,
        client,
        storage,
        sync_ctrl,
        ui_tx,
    );
    let mut ui = UiState::from_config_with_persona(&cfg, Persona::Jira);

    let att = AttachmentItem {
        id: "att-sso".into(),
        filename: "avatar.png".into(),
        mime_type: "image/png".into(),
        size: 128,
        author_name: None,
        created_at: String::new(),
        content_url: format!("{base_url}/fake-image.png"),
        thumbnail_url: None,
    };
    let mut img_ov = ImagePreviewOverlay::from_attachments("ATL-99", &[att], None).unwrap();
    img_ov.protocol = crate::img_preview::TerminalImageProtocol::Halfblock;
    ui.push_overlay(Overlay::ImagePreview(img_ov));

    // Trigger LoadPreviewImage -> downloads HTML bytes -> sniffs ContentKind::Html
    dispatch(Action::LoadPreviewImage, &mut app, &mut ui);

    let msg = tokio::time::timeout(std::time::Duration::from_secs(5), ui_rx.recv())
        .await
        .expect("PreviewImageSniffedAsHtml timed out")
        .expect("ui_rx closed");
    app.handle_ui_msg(&mut ui, msg);

    match ui.overlays.last() {
        Some(Overlay::HtmlPreview(ov)) => {
            assert_eq!(ov.title, "avatar.png");
            assert!(ov.is_js_active());
            assert!(ov.session().unwrap().raw_html().contains("SSO Login Gate"));
        }
        other => panic!("expected auto-routed HtmlPreview overlay, got {other:?}"),
    }
}

#[tokio::test]
async fn markdown_attachment_end_to_end_preview_renders_and_toggles_raw() {
    use axum::{routing::get, Router};
    use bitefoundry_html::SourceKind;
    use ratatui::{backend::TestBackend, Terminal};
    use tokio::net::TcpListener;

    let router = Router::new().route(
        "/readme.md",
        get(|| async { "# Title\n\n**bold** | [link](https://example.com)\n" }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base_url = format!("http://{addr}");

    let cfg = AppConfig {
        site_url: base_url.clone(),
        ..Default::default()
    };
    let auth = AuthManager::with_credentials(
        "test",
        crate::auth::StoredCredentials::BearerPat {
            site_url: base_url.clone(),
            token: "test-token".into(),
            deployment: crate::config::DeploymentKind::Cloud,
        },
    );
    let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (core_tx, _) = mpsc::unbounded_channel();
    let sync_ctrl = sync::spawn_sync_engine(cfg.clone(), client.clone(), storage.clone(), core_tx);
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();

    let mut app = AppState::new_with_persona(
        cfg.clone(),
        Persona::Jira,
        auth,
        client,
        storage,
        sync_ctrl,
        ui_tx,
    );
    let mut ui = UiState::from_config_with_persona(&cfg, Persona::Jira);

    let mut issue = IssueDetail::default();
    issue.summary.key = "ATL-42".into();
    issue.attachments = vec![AttachmentItem {
        id: "att-md".into(),
        filename: "README.md".into(),
        mime_type: "application/octet-stream".into(),
        size: 64,
        author_name: Some("Alice".into()),
        created_at: String::new(),
        content_url: format!("{base_url}/readme.md"),
        thumbnail_url: None,
    }];
    app.active_issue = Some(issue);
    ui.active_tab = WorkspaceTab::Issues;

    // Open Attachments overlay and verify [MD] badge
    dispatch(Action::OpenAttachments, &mut app, &mut ui);
    match ui.overlays.last() {
        Some(Overlay::Attachments(ov)) => {
            let rows = ov.rows();
            assert_eq!(rows.len(), 1);
            assert!(rows[0].is_markdown);
            assert_eq!(rows[0].icon(), "[MD]");
        }
        other => panic!("expected Attachments overlay, got {other:?}"),
    }

    // Press `v` -> dispatches HtmlPreview loading overlay and fetches bytes
    dispatch(Action::Input('v'), &mut app, &mut ui);
    assert!(
        matches!(ui.overlays.last(), Some(Overlay::HtmlPreview(_))),
        "pressing `v` on README.md must open Overlay::HtmlPreview"
    );

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let msg = tokio::time::timeout_at(deadline, ui_rx.recv())
            .await
            .expect("HtmlAttachmentLoaded timed out")
            .expect("ui_rx closed");
        let is_loaded = matches!(msg, crate::ui::app::UiMsg::HtmlAttachmentLoaded { .. });
        app.handle_ui_msg(&mut ui, msg);
        if is_loaded {
            break;
        }
    }

    let backend = TestBackend::new(96, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    let rendered_screen: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();

    match ui.overlays.last() {
        Some(Overlay::HtmlPreview(ov)) => {
            let sess = ov.session().expect("expected loaded Markdown session");
            assert_eq!(sess.source_kind(), SourceKind::Markdown);
            assert!(!ov.is_js_active());
            assert!(
                sess.serve_html().contains("<!DOCTYPE html>"),
                "serve_html() should produce standalone HTML for `o`"
            );
        }
        other => panic!("expected HtmlPreview overlay, got {other:?}"),
    }
    assert!(
        rendered_screen.contains("Title"),
        "expected heading:\n{rendered_screen}"
    );
    assert!(
        rendered_screen.contains("bold"),
        "expected bold text:\n{rendered_screen}"
    );
    assert!(
        rendered_screen.contains("link"),
        "expected link text:\n{rendered_screen}"
    );
    assert!(
        !rendered_screen.contains("**"),
        "raw `**` leaked into rendered Markdown preview:\n{rendered_screen}"
    );

    // Press `r` to toggle Raw Markdown mode -> shows raw `# Title`
    dispatch(Action::Input('r'), &mut app, &mut ui);
    assert!(
        matches!(ui.overlays.last(), Some(Overlay::HtmlPreview(ov)) if ov.is_raw_mode()),
        "pressing `r` must toggle raw mode"
    );
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    let raw_screen: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(
        raw_screen.contains("# Title"),
        "expected raw `# Title` after pressing `r`:\n{raw_screen}"
    );
}

fn key_action(ui: &UiState, code: ratatui::crossterm::event::KeyCode) -> Option<Action> {
    crate::ui::event::key_to_action(
        ratatui::crossterm::event::KeyEvent::new(
            code,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ),
        ui.active_tab,
        ui.focus,
        ui.has_overlay(),
        ui.accepts_text_input(),
        &ui.keymap,
    )
}

/// Confluence tab, SPACES section focused, three spaces (one personal).
fn spaces_section(app: &mut AppState, ui: &mut UiState) {
    let sp = |key: &str, name: &str, space_type: &str| SpaceSummary {
        id: format!("id-{key}"),
        key: key.into(),
        name: name.into(),
        space_type: space_type.into(),
        ..Default::default()
    };
    app.spaces = vec![
        sp("ENG", "Engineering", "global"),
        sp("OPS", "Operations", "global"),
        sp("~jdoe", "John Doe", "personal"),
    ];
    ui.active_tab = WorkspaceTab::Confluence;
    ui.focus = PaneFocus::Nav;
    ui.confluence_ui.nav_section = 0;
    ui.confluence_ui.selected_space = 0;
}

#[tokio::test]
async fn wiki_keyboard_opens_space_tree_page_and_returns_to_spaces() {
    use ratatui::crossterm::event::KeyCode;
    let (mut app, mut ui, _dir) = test_app_and_ui();
    spaces_section(&mut app, &mut ui);
    let site = app.tree_site(&ui);
    let parent = PageSummary {
        id: "p-parent".into(),
        space_key: "ENG".into(),
        title: "Architecture".into(),
        has_children: Some(true),
        ..Default::default()
    };
    let child = PageSummary {
        id: "p-child".into(),
        space_key: "ENG".into(),
        title: "Child Doc".into(),
        parent_id: Some("p-parent".into()),
        ..Default::default()
    };
    app.root_pages_by_space
        .insert(SiteKey::new(&site, "ENG"), vec![parent]);
    app.page_children_map
        .insert(SiteKey::new(&site, "p-parent"), vec![child]);
    let parent_node = SiteKey::new(&site, "p-parent");
    let press = |app: &mut AppState, ui: &mut UiState, code: KeyCode| {
        let action = key_action(ui, code).unwrap();
        dispatch(action, app, ui);
    };

    // Enter on a space moves into its page tree.
    ui.confluence_ui.selected_tree_row = 5;
    press(&mut app, &mut ui, KeyCode::Enter);
    assert_eq!(ui.confluence_ui.nav_section, 1);
    assert_eq!(ui.confluence_ui.selected_tree_row, 0);

    // `l` on a space does the same and does not toggle a tree row.
    ui.confluence_ui.nav_section = 0;
    press(&mut app, &mut ui, KeyCode::Char('l'));
    assert_eq!(ui.confluence_ui.nav_section, 1);
    assert!(!app.expanded_pages.contains(&parent_node));

    // Enter on a tree row opens the page (and expands it).
    press(&mut app, &mut ui, KeyCode::Enter);
    assert_eq!(
        app.active_page_target.as_ref().map(|(_, id)| id.as_str()),
        Some("p-parent")
    );
    assert!(app.expanded_pages.contains(&parent_node));

    // `h`: leaf child -> visible parent -> collapse parent -> back to SPACES.
    press(&mut app, &mut ui, KeyCode::Char('j'));
    assert_eq!(ui.confluence_ui.selected_tree_row, 1);
    press(&mut app, &mut ui, KeyCode::Char('h'));
    assert_eq!(ui.confluence_ui.selected_tree_row, 0);
    assert_eq!(ui.confluence_ui.nav_section, 1);
    press(&mut app, &mut ui, KeyCode::Char('h'));
    assert!(!app.expanded_pages.contains(&parent_node));
    assert_eq!(ui.confluence_ui.nav_section, 1);
    press(&mut app, &mut ui, KeyCode::Char('h'));
    assert_eq!(ui.confluence_ui.nav_section, 0);

    // An empty tree also returns to SPACES.
    app.root_pages_by_space.clear();
    ui.confluence_ui.nav_section = 1;
    press(&mut app, &mut ui, KeyCode::Left);
    assert_eq!(ui.confluence_ui.nav_section, 0);
}

#[tokio::test]
async fn slash_activates_space_filter_only_in_spaces_section() {
    use ratatui::crossterm::event::KeyCode;
    let (mut app, mut ui, _dir) = test_app_and_ui();
    spaces_section(&mut app, &mut ui);

    // Page tree section: `/` keeps opening unified search.
    ui.confluence_ui.nav_section = 1;
    let slash = key_action(&ui, KeyCode::Char('/')).unwrap();
    assert_eq!(slash, Action::FocusFilter);
    dispatch(slash, &mut app, &mut ui);
    assert!(!ui.confluence_ui.space_filter_active);
    assert_eq!(ui.active_tab, WorkspaceTab::Search);

    // Reader focus with the SPACES section remembered: still unified search.
    spaces_section(&mut app, &mut ui);
    ui.focus = PaneFocus::Main;
    dispatch(Action::FocusFilter, &mut app, &mut ui);
    assert!(!ui.confluence_ui.space_filter_active);
    assert_eq!(ui.active_tab, WorkspaceTab::Search);

    // SPACES section focused: `/` opens the inline space filter.
    spaces_section(&mut app, &mut ui);
    dispatch(
        key_action(&ui, KeyCode::Char('/')).unwrap(),
        &mut app,
        &mut ui,
    );
    assert!(ui.confluence_ui.space_filter_active);
    assert!(ui.accepts_text_input());
    assert_eq!(ui.active_tab, WorkspaceTab::Confluence);
    assert_eq!(ui.focus, PaneFocus::Nav);

    // Leaving the tab (a tab click) closes it.
    switch_tab(WorkspaceTab::Board, &mut app, &mut ui);
    assert!(!ui.confluence_ui.space_filter_active);
    assert!(!ui.accepts_text_input());
}

#[tokio::test]
async fn esc_clears_then_closes_space_filter() {
    use ratatui::crossterm::event::KeyCode;
    let (mut app, mut ui, _dir) = test_app_and_ui();
    spaces_section(&mut app, &mut ui);
    dispatch(Action::FocusFilter, &mut app, &mut ui);
    for ch in "ops".chars() {
        dispatch(
            key_action(&ui, KeyCode::Char(ch)).unwrap(),
            &mut app,
            &mut ui,
        );
    }
    assert_eq!(app.visible_space_indices(&ui), vec![1]);
    assert_eq!(
        ui.confluence_ui.selected_space, 1,
        "filtered-out selection moves to the match"
    );

    let esc = key_action(&ui, KeyCode::Esc).unwrap();
    assert_eq!(esc, Action::CloseOverlay);
    dispatch(esc, &mut app, &mut ui);
    assert_eq!(
        ui.confluence_ui.space_filter.text, "",
        "first Esc clears the query"
    );
    assert!(
        ui.confluence_ui.space_filter_active,
        "and keeps the filter open"
    );
    assert_eq!(app.visible_space_indices(&ui), vec![0, 1, 2]);

    dispatch(key_action(&ui, KeyCode::Esc).unwrap(), &mut app, &mut ui);
    assert!(
        !ui.confluence_ui.space_filter_active,
        "second Esc closes it"
    );
    assert!(!ui.accepts_text_input());
    assert_eq!(ui.confluence_ui.selected_space, 1, "selection is kept");
    assert_eq!(ui.active_tab, WorkspaceTab::Confluence);
    assert_eq!(ui.focus, PaneFocus::Nav);
}

#[tokio::test]
async fn typing_in_space_filter_does_not_trigger_shortcuts() {
    use ratatui::crossterm::event::KeyCode;
    let (mut app, mut ui, _dir) = test_app_and_ui();
    spaces_section(&mut app, &mut ui);
    dispatch(
        key_action(&ui, KeyCode::Char('/')).unwrap(),
        &mut app,
        &mut ui,
    );

    // `n` new page, `q` quit, `m` transition, `r` sync, `1` tab, `e` edit.
    for ch in "nqmr1e".chars() {
        let act = key_action(&ui, KeyCode::Char(ch)).unwrap();
        assert_eq!(act, Action::Input(ch));
        assert!(!dispatch(act, &mut app, &mut ui), "`{ch}` must not quit");
    }
    assert_eq!(ui.confluence_ui.space_filter.text, "nqmr1e");
    assert!(ui.overlays.is_empty(), "no form or overlay opened");
    assert_eq!(ui.active_tab, WorkspaceTab::Confluence);
    assert!(!app.syncing, "`r` did not start a sync");

    // Up/Down move within the matches; Enter opens the selection and keeps the query.
    for _ in 0..6 {
        dispatch(
            key_action(&ui, KeyCode::Backspace).unwrap(),
            &mut app,
            &mut ui,
        );
    }
    dispatch(
        key_action(&ui, KeyCode::Char('o')).unwrap(),
        &mut app,
        &mut ui,
    );
    assert_eq!(
        app.visible_space_indices(&ui),
        vec![1, 2],
        "OPS, then John Doe"
    );
    dispatch(key_action(&ui, KeyCode::Down).unwrap(), &mut app, &mut ui);
    assert_eq!(ui.confluence_ui.selected_space, 2);
    dispatch(key_action(&ui, KeyCode::Up).unwrap(), &mut app, &mut ui);
    assert_eq!(ui.confluence_ui.selected_space, 1);
    dispatch(key_action(&ui, KeyCode::Enter).unwrap(), &mut app, &mut ui);
    assert!(!ui.confluence_ui.space_filter_active);
    assert_eq!(ui.confluence_ui.space_filter.text, "o");
    assert!(
        ui.tasks.running().any(|t| t.label == "Space OPS"),
        "OPS is loading"
    );

    // Closed: letters are shortcuts again, and j/k still step within the matches.
    assert_eq!(key_action(&ui, KeyCode::Char('n')), Some(Action::NewItem));
    dispatch(Action::MoveDown, &mut app, &mut ui);
    assert_eq!(ui.confluence_ui.selected_space, 2);
    dispatch(Action::MoveDown, &mut app, &mut ui);
    assert_eq!(ui.confluence_ui.selected_space, 2, "ENG is filtered out");
}

#[tokio::test]
async fn new_page_form_flags_personal_space_owner() {
    let (mut app, mut ui, _dir) = test_app_and_ui();
    spaces_section(&mut app, &mut ui);
    app.spaces.push(SpaceSummary {
        id: "id-asmith".into(),
        key: "~asmith".into(),
        name: "Anna Smith".into(),
        space_type: "personal".into(),
        ..Default::default()
    });
    app.active_page = None;

    let open = |app: &mut AppState, ui: &mut UiState, idx: usize| {
        ui.confluence_ui.selected_space = idx;
        dispatch(Action::NewItem, app, ui);
        let form = match ui.overlays.last() {
            Some(Overlay::PageForm(f)) => (
                f.personal_space,
                f.personal_owner_is_me,
                f.space_name.clone(),
            ),
            other => panic!("expected page form, got {other:?}"),
        };
        ui.pop_overlay();
        form
    };

    assert_eq!(
        open(&mut app, &mut ui, 0),
        (false, None, Some("Engineering".into()))
    );
    assert_eq!(
        open(&mut app, &mut ui, 2),
        (true, None, Some("John Doe".into())),
        "no cached identity: owner unknown"
    );
    app.me = Some(crate::models::UserSummary {
        id: "JDOE".into(),
        display_name: "John Doe".into(),
        ..Default::default()
    });
    assert_eq!(
        open(&mut app, &mut ui, 2).1,
        Some(true),
        "own space, case-insensitive"
    );
    assert_eq!(
        open(&mut app, &mut ui, 3).1,
        Some(false),
        "someone else's space"
    );
}

#[tokio::test]
async fn buttons_work_while_inline_text_input_is_active() {
    use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let (mut app, mut ui, _dir) = test_app_and_ui();

    // Tab 5 Search defaults to SearchBar (accepts_text_input() == true).
    switch_tab(WorkspaceTab::Search, &mut app, &mut ui);
    assert!(ui.accepts_text_input());
    ui.hitmap.clear();
    ui.hitmap
        .add_line(10, 0, 12, HitTarget::Button(ButtonId::SiteSwitcher));

    let ev = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 12,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    let action = crate::ui::event::mouse_to_action(ev, &ui.hitmap).unwrap();
    dispatch(action, &mut app, &mut ui);
    assert!(
        matches!(ui.overlays.last(), Some(Overlay::SiteSwitcher(_))),
        "clicking SiteSwitcher button must work while SearchBar is focused"
    );
    ui.pop_overlay();

    // Issues local filter active: clicking CommandPalette button must open it & clear filter mode.
    switch_tab(WorkspaceTab::Issues, &mut app, &mut ui);
    ui.issue_ui.local_filter_active = true;
    assert!(ui.accepts_text_input());
    ui.hitmap.clear();
    ui.hitmap
        .add_line(20, 0, 14, HitTarget::Button(ButtonId::CommandPalette));
    let ev2 = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 22,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    let action2 = crate::ui::event::mouse_to_action(ev2, &ui.hitmap).unwrap();
    dispatch(action2, &mut app, &mut ui);
    assert!(matches!(
        ui.overlays.last(),
        Some(Overlay::CommandPalette(_))
    ));
    assert!(!ui.issue_ui.local_filter_active);
}

#[tokio::test]
async fn board_detail_click_focuses_detail_and_local_filter_clears_on_click_away() {
    let (mut app, mut ui, _dir) = test_app_and_ui();

    // Board tab: clicking DetailPane must focus PaneFocus::Detail (not Main).
    ui.active_tab = WorkspaceTab::Board;
    ui.focus = PaneFocus::Main;
    ui.board_ui.drawer_open = true;
    ui.hitmap.clear();
    ui.hitmap
        .add(Rect::new(60, 2, 40, 20), HitTarget::DetailPane);
    dispatch(Action::MouseClick { row: 5, col: 70 }, &mut app, &mut ui);
    assert_eq!(ui.focus, PaneFocus::Detail);

    // Issues tab: clicking an IssueRow while local_filter_active is true must clear it.
    ui.active_tab = WorkspaceTab::Issues;
    ui.issue_ui.local_filter_active = true;
    ui.hitmap.clear();
    ui.hitmap.add_line(2, 5, 30, HitTarget::IssueRow(0));
    dispatch(Action::MouseClick { row: 5, col: 10 }, &mut app, &mut ui);
    assert!(!ui.issue_ui.local_filter_active);
    assert_eq!(ui.focus, PaneFocus::Nav);
}

#[tokio::test]
async fn hover_targeted_scroll_targets_hovered_pane_across_tabs() {
    let (mut app, mut ui, _dir) = test_app_and_ui();

    // Board: hover over KanbanColumn(1) while drawer is open and selected_col == 0.
    app.board_issues = vec![
        IssueSummary {
            key: "ATL-1".into(),
            summary: "Todo 1".into(),
            status: crate::models::IssueStatus {
                id: "1".into(),
                name: "To Do".into(),
                category: crate::models::StatusCategory::Todo,
            },
            ..Default::default()
        },
        IssueSummary {
            key: "ATL-2".into(),
            summary: "Prog 1".into(),
            status: crate::models::IssueStatus {
                id: "2".into(),
                name: "In Progress".into(),
                category: crate::models::StatusCategory::InProgress,
            },
            ..Default::default()
        },
        IssueSummary {
            key: "ATL-3".into(),
            summary: "Prog 2".into(),
            status: crate::models::IssueStatus {
                id: "3".into(),
                name: "In Progress".into(),
                category: crate::models::StatusCategory::InProgress,
            },
            ..Default::default()
        },
    ];
    ui.active_tab = WorkspaceTab::Board;
    ui.board_ui.drawer_open = true;
    ui.board_ui.selected_col = 0;
    ui.board_ui.selected_row = 0;
    ui.board_ui.detail_scroll = 0;
    ui.hitmap.clear();
    ui.hitmap
        .add(Rect::new(30, 3, 25, 20), HitTarget::KanbanColumn(1));
    dispatch(
        Action::MouseScroll {
            delta: 3,
            row: 10,
            col: 40,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.board_ui.selected_col, 1);
    assert_eq!(ui.board_ui.selected_row, 1);
    assert_eq!(
        ui.board_ui.detail_scroll, 0,
        "scrolling KanbanColumn gap must NOT scroll the detail drawer"
    );

    // My Work: active_column is 0, hovering MyWorkPagesPane scrolls selected_page.
    app.my_pages = vec![
        PageSummary {
            id: "p1".into(),
            title: "Page 1".into(),
            ..Default::default()
        },
        PageSummary {
            id: "p2".into(),
            title: "Page 2".into(),
            ..Default::default()
        },
    ];
    ui.active_tab = WorkspaceTab::MyWork;
    ui.my_work_ui.active_column = 0;
    ui.my_work_ui.selected_page = 0;
    ui.hitmap.clear();
    ui.hitmap
        .add(Rect::new(50, 3, 40, 20), HitTarget::MyWorkPagesPane);
    dispatch(
        Action::MouseScroll {
            delta: 3,
            row: 6,
            col: 60,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.my_work_ui.selected_page, 1);
    assert_eq!(ui.my_work_ui.selected_issue, 0);
}

#[tokio::test]
async fn right_click_context_menu_matches_my_work_page_and_wiki_tree() {
    let (mut app, mut ui, _dir) = test_app_and_ui();
    app.my_pages = vec![PageSummary {
        id: "pg-42".into(),
        title: "Runbook".into(),
        web_url: "https://acme.atlassian.net/wiki/pages/42".into(),
        ..Default::default()
    }];
    app.active_page = None;
    ui.active_tab = WorkspaceTab::MyWork;
    ui.hitmap.clear();
    ui.hitmap.add_line(50, 6, 30, HitTarget::MyWorkPage(0));

    dispatch(
        Action::MouseRightClick { row: 6, col: 55 },
        &mut app,
        &mut ui,
    );
    match ui.overlays.last() {
        Some(Overlay::ContextMenu(menu)) => {
            assert!(
                matches!(
                    &menu.context,
                    crate::ui::overlays::context_menu::ContextTarget::ConfluencePage {
                        page_id,
                        ..
                    } if page_id == "pg-42"
                ),
                "expected ConfluencePage menu for MyWorkPage, got {:?}",
                menu.context
            );
        }
        other => panic!("expected ContextMenu, got {other:?}"),
    }
}

#[tokio::test]
async fn confirm_dialog_buttons_and_backdrop_close_and_context_menu_body() {
    let (mut app, mut ui, _dir) = test_app_and_ui();

    // ConfirmDialog: clicking OverlaySubmit dispatches on_confirm and closes.
    ui.push_overlay(Overlay::confirm(
        "Proceed?",
        Some(Action::ToggleHrefDisplay),
    ));
    assert!(!ui.show_hrefs);
    ui.hitmap.clear();
    ui.hitmap
        .add(Rect::new(10, 5, 40, 8), HitTarget::OverlayBody);
    ui.hitmap
        .add_line(14, 10, 15, HitTarget::Button(ButtonId::OverlaySubmit));
    dispatch(Action::MouseClick { row: 10, col: 16 }, &mut app, &mut ui);
    assert!(ui.overlays.is_empty());
    assert!(ui.show_hrefs);

    // ContextMenu: clicking OverlayBody (border/title) must NOT dismiss it.
    ui.push_overlay(Overlay::ContextMenu(ContextMenuOverlay::for_global((
        10, 5,
    ))));
    ui.hitmap.clear();
    ui.hitmap
        .add(Rect::new(10, 5, 30, 10), HitTarget::OverlayBody);
    dispatch(Action::MouseClick { row: 5, col: 12 }, &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::ContextMenu(_))));

    // Clicking outside OverlayBody dismisses any overlay (including Settings).
    ui.pop_overlay();
    ui.push_overlay(Overlay::Settings(SettingsOverlay::from_config(&app, &ui)));
    ui.hitmap.clear();
    ui.hitmap
        .add(Rect::new(20, 5, 40, 15), HitTarget::OverlayBody);
    dispatch(Action::MouseClick { row: 1, col: 1 }, &mut app, &mut ui);
    assert!(ui.overlays.is_empty());
}

#[tokio::test]
async fn unknown_children_row_expands_on_enter_double_click_chevron_then_settles() {
    let (mut app, mut ui, _dir) = test_app_and_ui();
    spaces_section(&mut app, &mut ui);
    let site = app.tree_site(&ui);
    // Cloud (and DC without the children.page expansion) leaves has_children unknown.
    let home = PageSummary {
        id: "p-home".into(),
        space_key: "ENG".into(),
        title: "Space Home".into(),
        has_children: None,
        ..Default::default()
    };
    app.root_pages_by_space
        .insert(SiteKey::new(&site, "ENG"), vec![home]);
    let node = SiteKey::new(&site, "p-home");
    ui.confluence_ui.nav_section = 1;
    ui.confluence_ui.selected_tree_row = 0;

    let row = app.current_confluence_tree(&ui)[0].clone();
    assert!(row.expandable, "unknown children must be expandable");
    assert!(!row.has_children);

    // Enter expands; Enter again collapses.
    dispatch(Action::Activate, &mut app, &mut ui);
    assert!(app.expanded_pages.contains(&node));
    dispatch(Action::Activate, &mut app, &mut ui);
    assert!(!app.expanded_pages.contains(&node));

    // Double-click on the title expands; a single click only opens the page.
    ui.hitmap.clear();
    ui.hitmap.add_line(2, 6, 25, HitTarget::TreeRow(0));
    ui.hitmap.add_line(2, 6, 3, HitTarget::TreeChevron(0));
    ui.clicks.reset();
    dispatch(Action::MouseClick { row: 6, col: 10 }, &mut app, &mut ui);
    assert!(!app.expanded_pages.contains(&node));
    dispatch(Action::MouseClick { row: 6, col: 10 }, &mut app, &mut ui);
    assert!(app.expanded_pages.contains(&node));

    // Chevron click collapses and expands.
    ui.clicks.reset();
    dispatch(Action::MouseClick { row: 6, col: 2 }, &mut app, &mut ui);
    assert!(!app.expanded_pages.contains(&node));
    ui.clicks.reset();
    dispatch(Action::MouseClick { row: 6, col: 2 }, &mut app, &mut ui);
    assert!(app.expanded_pages.contains(&node));

    // An empty child listing settles the row to a confirmed leaf.
    app.handle_ui_msg(
        &mut ui,
        UiMsg::ChildPagesLoaded {
            site_id: site.clone(),
            parent_id: "p-home".into(),
            task_label: "Child pages: Space Home".into(),
            children: Ok(vec![]),
        },
    );
    assert_eq!(
        app.root_pages_by_space[&SiteKey::new(&site, "ENG")][0].has_children,
        Some(false)
    );
    let row = app.current_confluence_tree(&ui)[0].clone();
    assert!(!row.expandable);
    assert!(!row.has_children);

    // A confirmed leaf no longer toggles on Enter or double-click.
    app.expanded_pages.remove(&node);
    dispatch(Action::Activate, &mut app, &mut ui);
    assert!(!app.expanded_pages.contains(&node));
    ui.clicks.reset();
    dispatch(Action::MouseClick { row: 6, col: 10 }, &mut app, &mut ui);
    dispatch(Action::MouseClick { row: 6, col: 10 }, &mut app, &mut ui);
    assert!(!app.expanded_pages.contains(&node));
}

#[tokio::test]
async fn tree_chevron_toggles_without_opening_and_directory_double_click_opens() {
    let (mut app, mut ui, _dir) = test_app_and_ui();

    // Wiki tree: TreeChevron expands without loading page; TreeRow does not collapse.
    spaces_section(&mut app, &mut ui);
    let site = app.tree_site(&ui);
    let parent = PageSummary {
        id: "p-parent".into(),
        space_key: "ENG".into(),
        title: "Architecture".into(),
        has_children: Some(true),
        ..Default::default()
    };
    let child = PageSummary {
        id: "p-child".into(),
        space_key: "ENG".into(),
        title: "Child Doc".into(),
        parent_id: Some("p-parent".into()),
        ..Default::default()
    };
    app.root_pages_by_space
        .insert(SiteKey::new(&site, "ENG"), vec![parent]);
    app.page_children_map
        .insert(SiteKey::new(&site, "p-parent"), vec![child]);
    ui.confluence_ui.nav_section = 1;
    ui.hitmap.clear();
    ui.hitmap.add_line(2, 6, 25, HitTarget::TreeRow(0));
    ui.hitmap.add_line(2, 6, 3, HitTarget::TreeChevron(0));

    // Click chevron -> expands!
    dispatch(Action::MouseClick { row: 6, col: 2 }, &mut app, &mut ui);
    assert!(app
        .expanded_pages
        .contains(&SiteKey::new(&site, "p-parent")));

    // Single-click title -> stays expanded (does NOT accidentally collapse!).
    dispatch(Action::MouseClick { row: 6, col: 10 }, &mut app, &mut ui);
    assert!(app
        .expanded_pages
        .contains(&SiteKey::new(&site, "p-parent")));

    // Directory: single-click selects project, double-click opens Issues with project JQL.
    app.projects = vec![
        crate::models::ProjectSummary {
            id: "1".into(),
            key: "AAA".into(),
            name: "Alpha".into(),
            ..Default::default()
        },
        crate::models::ProjectSummary {
            id: "2".into(),
            key: "BBB".into(),
            name: "Beta".into(),
            ..Default::default()
        },
    ];
    app.project_site_ids = vec!["default".into(), "default".into()];
    ui.active_tab = WorkspaceTab::Directory;
    ui.clicks.reset();
    ui.hitmap.clear();
    ui.hitmap
        .add_line(2, 10, 30, HitTarget::DirectoryProject(1));

    dispatch(Action::MouseClick { row: 10, col: 5 }, &mut app, &mut ui);
    assert_eq!(ui.active_tab, WorkspaceTab::Directory);
    assert_eq!(ui.directory_ui.selected_project, 1);

    dispatch(Action::MouseClick { row: 10, col: 5 }, &mut app, &mut ui);
    assert_eq!(ui.active_tab, WorkspaceTab::Issues);
    assert!(ui.issue_ui.jql.text.contains("project = BBB"));
}

#[tokio::test]
async fn custom_jql_protected_from_background_sync_and_seq_guards_drop_stale_loads() {
    let (mut app, mut ui, _dir) = test_app_and_ui();

    // Simulate active custom JQL results.
    app.issues_custom_query = true;
    app.issues = vec![IssueSummary {
        key: "CUST-9".into(),
        summary: "Custom Query Issue".into(),
        ..Default::default()
    }];
    app.issue_site_ids = vec!["default".into()];

    // 45s background IssuesUpdated arrives with my_open_issues -> must NOT clobber custom JQL!
    let bg_issue = IssueSummary {
        key: "BG-1".into(),
        summary: "Background Issue".into(),
        ..Default::default()
    };
    app.handle_core_event(
        &mut ui,
        crate::models::CoreEvent::IssuesUpdated {
            site_id: "default".into(),
            issues: vec![bg_issue],
        },
    );
    assert_eq!(app.issues.len(), 1);
    assert_eq!(app.issues[0].key, "CUST-9");

    // Stale IssuesLoaded (seq < app.issues_req_seq) must be dropped.
    app.issues_req_seq = 5;
    app.handle_ui_msg(
        &mut ui,
        UiMsg::IssuesLoaded {
            seq: 3,
            site_id: "default".into(),
            issues: vec![IssueSummary {
                key: "STALE-1".into(),
                summary: "Old response".into(),
                ..Default::default()
            }],
            label: "Old".into(),
        },
    );
    assert_eq!(app.issues[0].key, "CUST-9");

    // MultiSiteSyncFinished must NOT wipe active local search hits.
    ui.search_ui.query.set_text("hello");
    ui.search_ui.is_remote = false;
    app.search_hits = vec![crate::models::UnifiedSearchHit {
        kind: SearchHitKind::JiraIssue,
        id_or_key: "ATL-1".into(),
        title: "Hello world".into(),
        container: "ATL".into(),
        status_or_version: "Open".into(),
        snippet: String::new(),
        web_url: String::new(),
        updated_at: String::new(),
    }];
    app.search_hit_site_ids = vec!["default".into()];
    app.search_hit_site_labels = vec![None];
    // Seed matching item in SQLite so re-running local search keeps hits populated.
    let _ = app.storage.upsert_issues_for_site(
        "default",
        &[IssueSummary {
            key: "ATL-1".into(),
            summary: "Hello world".into(),
            ..Default::default()
        }],
    );
    app.handle_ui_msg(
        &mut ui,
        UiMsg::MultiSiteSyncFinished(crate::sync::MultiSiteSyncOutcome {
            total_sites: 1,
            succeeded_sites: 1,
            per_site: Vec::new(),
            summary: "ok".into(),
        }),
    );
    assert!(
        !app.search_hits.is_empty(),
        "MultiSiteSyncFinished must not wipe active Search tab query with empty string"
    );
}

#[tokio::test]
async fn all_sites_my_work_filters_per_site_me_id() {
    let storage = Storage::open_in_memory().unwrap();
    let make_issue =
        |key: &str, assignee_id: &str, cat: crate::models::StatusCategory| IssueSummary {
            key: key.into(),
            summary: format!("Issue {key}"),
            assignee: Some(crate::models::UserSummary {
                id: assignee_id.into(),
                display_name: assignee_id.into(),
                ..Default::default()
            }),
            status: crate::models::IssueStatus {
                id: String::new(),
                name: if cat == crate::models::StatusCategory::Done {
                    "Done".into()
                } else {
                    "In Progress".into()
                },
                category: cat,
            },
            ..Default::default()
        };
    storage
        .upsert_issues_for_site(
            "site-a",
            &[
                make_issue("A-1", "me-a", crate::models::StatusCategory::InProgress),
                make_issue(
                    "A-2",
                    "other-user",
                    crate::models::StatusCategory::InProgress,
                ),
                make_issue("A-3", "me-a", crate::models::StatusCategory::Done),
            ],
        )
        .unwrap();
    storage
        .upsert_issues_for_site(
            "site-b",
            &[
                make_issue("B-1", "me-b", crate::models::StatusCategory::Todo),
                make_issue("B-2", "someone-else", crate::models::StatusCategory::Todo),
            ],
        )
        .unwrap();

    let mut me_ids = std::collections::HashMap::new();
    me_ids.insert("site-a".to_string(), "me-a".to_string());
    me_ids.insert("site-b".to_string(), "me-b".to_string());

    let rows = storage
        .list_my_work_all_sites_for_users(&me_ids, 40)
        .unwrap();
    let keys: Vec<String> = rows.into_iter().map(|(_, i)| i.key).collect();
    assert_eq!(keys.len(), 2);
    assert!(keys.contains(&"A-1".to_string()));
    assert!(keys.contains(&"B-1".to_string()));
    assert!(!keys.contains(&"A-2".to_string()));
    assert!(!keys.contains(&"A-3".to_string()));
    assert!(!keys.contains(&"B-2".to_string()));
}

#[tokio::test]
async fn theme_picker_live_previews_reverts_on_esc_and_saves_on_enter() {
    let (mut app, mut ui, dir) = test_app_and_ui();
    app.config.theme = ThemePreset::Dark;
    app.config.theme_name = None;
    ui.theme = crate::ui::theme::Theme::detect(app.config.theme);
    let orig_sidebar = ui.theme.bg_sidebar;
    let orig_canvas = ui.theme.bg_canvas;

    // Open ThemePicker via built-in-only catalog for deterministic behavior.
    let catalog = bitefoundry_theme::discover_themes(&[]);
    let picker = bitefoundry_theme::ThemePickerState::new(catalog, "midnight-dark");
    ui.push_overlay(Overlay::ThemePicker(Box::new(picker)));
    assert!(!ui.accepts_text_input());

    // Move down -> Obsidian Dark live preview applied immediately.
    dispatch(Action::MoveDown, &mut app, &mut ui);
    assert_eq!(
        ui.theme.bg_sidebar,
        bitefoundry_theme::obsidian_dark().bg_sidebar
    );
    assert_ne!(ui.theme.bg_sidebar, orig_sidebar);

    // Press `/` to enter filter mode -> accepts_text_input becomes true, type "nord" -> live preview Nord.
    dispatch(Action::Input('/'), &mut app, &mut ui);
    assert!(ui.accepts_text_input());
    for ch in "nord".chars() {
        dispatch(Action::Input(ch), &mut app, &mut ui);
    }
    assert_eq!(ui.theme.bg_sidebar, bitefoundry_theme::nord().bg_sidebar);

    // First Esc clears filter and stays open; second Esc reverts theme without saving config.toml.
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_))));
    assert!(!ui.accepts_text_input());

    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(ui.overlays.is_empty());
    assert_eq!(ui.theme.bg_sidebar, orig_sidebar);
    assert_eq!(ui.theme.bg_canvas, orig_canvas);
    assert_eq!(app.config.theme_name, None);
    assert!(!dir.path().join("config.toml").exists());

    // Re-open, filter to Dracula, and press Enter -> persists `theme_name` + toast.
    let catalog = bitefoundry_theme::discover_themes(&[]);
    let picker = bitefoundry_theme::ThemePickerState::new(catalog, "midnight-dark");
    ui.push_overlay(Overlay::ThemePicker(Box::new(picker)));
    dispatch(Action::Input('/'), &mut app, &mut ui);
    for ch in "dracula".chars() {
        dispatch(Action::Input(ch), &mut app, &mut ui);
    }
    dispatch(Action::Submit, &mut app, &mut ui);

    assert!(ui.overlays.is_empty());
    assert_eq!(app.config.theme_name.as_deref(), Some("dracula"));
    assert_eq!(ui.theme.bg_sidebar, bitefoundry_theme::dracula().bg_sidebar);
    let saved = AppConfig::load_from(&dir.path().join("config.toml")).unwrap();
    assert_eq!(saved.theme_name.as_deref(), Some("dracula"));
    assert!(ui
        .toasts
        .current()
        .is_some_and(|t| t.message.contains("Theme saved: Dracula")));

    // Command Palette exposes `"Theme: Switch Theme"` opening `Overlay::ThemePicker`.
    dispatch(Action::OpenCommandPalette, &mut app, &mut ui);
    dispatch(
        Action::Paste("Theme: Switch Theme".into()),
        &mut app,
        &mut ui,
    );
    dispatch(Action::Submit, &mut app, &mut ui);
    assert!(matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_))));
}

#[tokio::test]
async fn theme_picker_mouse_hover_filter_preview_confirm_and_cancel_outside() {
    let (mut app, mut ui, dir) = test_app_and_ui();
    app.config.theme = ThemePreset::Dark;
    app.config.theme_name = None;
    let catalog = bitefoundry_theme::discover_themes(&[]);
    let picker = bitefoundry_theme::ThemePickerState::new(catalog, "midnight-dark");
    ui.theme = crate::ui::theme::Theme::detect(app.config.theme);
    let orig_sidebar = ui.theme.bg_sidebar;
    ui.push_overlay(Overlay::ThemePicker(Box::new(picker)));

    let backend = ratatui::backend::TestBackend::new(120, 36);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();

    // Layout populated with visible row rects and filter bar.
    assert!(ui.theme_picker_layout.row_rects.len() >= 5);
    let (target_idx, target_rect) = ui
        .theme_picker_layout
        .row_rects
        .iter()
        .copied()
        .find(|(idx, _)| *idx == 3)
        .expect("row 3 should be visible in ThemePicker");

    // Hover over row 3 highlights it without mutating selection yet.
    dispatch(
        Action::MouseMove {
            row: target_rect.y,
            col: target_rect.x + 2,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.theme_picker_hover, Some(target_idx));

    // Clicking the filter bar activates typing mode.
    let filter_rect = ui.theme_picker_layout.filter_area;
    dispatch(
        Action::MouseClick {
            row: filter_rect.y,
            col: filter_rect.x + 1,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.accepts_text_input());

    // Single-clicking row 3 live-previews its theme without closing modal.
    ui.clicks.reset();
    dispatch(
        Action::MouseClick {
            row: target_rect.y,
            col: target_rect.x + 2,
        },
        &mut app,
        &mut ui,
    );
    assert!(matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_))));
    assert_ne!(ui.theme.bg_sidebar, orig_sidebar);

    // Clicking outside modal cancels and reverts theme cleanly without saving.
    dispatch(Action::MouseClick { row: 0, col: 0 }, &mut app, &mut ui);
    assert!(ui.overlays.is_empty());
    assert_eq!(ui.theme.bg_sidebar, orig_sidebar);
    assert_eq!(ui.theme_picker_hover, None);
    assert!(!dir.path().join("config.toml").exists());

    // Re-open, single-click row 3 to preview, then click selected row 3 again to confirm & save.
    let catalog = bitefoundry_theme::discover_themes(&[]);
    let picker = bitefoundry_theme::ThemePickerState::new(catalog, "midnight-dark");
    ui.push_overlay(Overlay::ThemePicker(Box::new(picker)));
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    let (_, row3) = ui
        .theme_picker_layout
        .row_rects
        .iter()
        .copied()
        .find(|(idx, _)| *idx == 3)
        .unwrap();

    ui.clicks.reset();
    dispatch(
        Action::MouseClick {
            row: row3.y,
            col: row3.x + 2,
        },
        &mut app,
        &mut ui,
    );
    assert!(matches!(ui.overlays.last(), Some(Overlay::ThemePicker(_))));

    // Second click on already-selected row confirms & persists config.toml.
    dispatch(
        Action::MouseClick {
            row: row3.y,
            col: row3.x + 2,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.overlays.is_empty());
    assert!(app.config.theme_name.is_some());
    assert!(dir.path().join("config.toml").exists());
    assert_eq!(ui.theme_picker_hover, None);
}

fn draw_test_frame(
    terminal: &mut ratatui::Terminal<ratatui::backend::TestBackend>,
    app: &AppState,
    ui: &mut UiState,
) {
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, app, ui);
        })
        .unwrap();
}

fn selection_key(
    ui: &mut UiState,
    code: ratatui::crossterm::event::KeyCode,
    mods: ratatui::crossterm::event::KeyModifiers,
) -> Option<Action> {
    crate::ui::event::resolve_key_with_leader(
        ratatui::crossterm::event::KeyEvent::new(code, mods),
        ui,
    )
}

#[tokio::test]
async fn drag_selection_persists_after_mouse_up_and_copies_only_on_ctrl_c_or_y() {
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};

    let (mut app, mut ui, _dir) = test_app_and_ui();
    ui.active_tab = WorkspaceTab::Issues;
    if let Some(issue) = app.active_issue.as_mut() {
        issue.description_markdown = "Alpha Beta Gamma selection line".into();
    }

    let backend = ratatui::backend::TestBackend::new(120, 36);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    draw_test_frame(&mut terminal, &app, &mut ui);

    let detail_rect = ui
        .hitmap
        .region_of(HitTarget::DetailPane)
        .expect("DetailPane registered");
    let anchor_row = detail_rect.y + 3;
    let anchor_col = detail_rect.x + 2;

    // 1-cell jitter stays Pending and releases to Idle without copying.
    dispatch(
        Action::MouseClick {
            row: anchor_row,
            col: anchor_col,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.drag_selection.is_pending());
    dispatch(
        Action::MouseDrag {
            row: anchor_row,
            col: anchor_col + 1,
        },
        &mut app,
        &mut ui,
    );
    assert!(!ui.drag_selection.is_active());
    dispatch(
        Action::MouseUp {
            row: anchor_row,
            col: anchor_col + 1,
        },
        &mut app,
        &mut ui,
    );
    assert!(!ui.drag_selection.has_selection());
    assert!(ui.pending_osc52.is_none());

    // Dragging >= 2 cells activates selection and renders the REVERSED highlight.
    dispatch(
        Action::MouseClick {
            row: anchor_row,
            col: anchor_col,
        },
        &mut app,
        &mut ui,
    );
    draw_test_frame(&mut terminal, &app, &mut ui);
    dispatch(
        Action::MouseDrag {
            row: anchor_row,
            col: anchor_col + 18,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.drag_selection.is_active());
    draw_test_frame(&mut terminal, &app, &mut ui);
    assert!(terminal.backend().buffer()[(anchor_col + 2, anchor_row)]
        .modifier
        .contains(ratatui::style::Modifier::REVERSED));

    // Mouse-up commits a persistent Selected highlight with NO auto-copy.
    dispatch(
        Action::MouseUp {
            row: anchor_row,
            col: anchor_col + 18,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.drag_selection.has_selection());
    assert!(ui.pending_osc52.is_none());
    draw_test_frame(&mut terminal, &app, &mut ui);
    assert!(terminal.backend().buffer()[(anchor_col + 2, anchor_row)]
        .modifier
        .contains(ratatui::style::Modifier::REVERSED));
    let expected = ui.drag_selection.selected_text().expect("selected text");

    // Ctrl+C copies (clipboard + OSC 52 + toast) instead of quitting and keeps the highlight.
    let act = selection_key(&mut ui, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(act, Some(Action::CopySelection));
    assert!(!dispatch(act.unwrap(), &mut app, &mut ui));
    let osc = ui.pending_osc52.take().expect("OSC 52 queued by Ctrl+C");
    assert_eq!(osc, bitefoundry_tui_mouse::encode_osc52_auto(&expected));
    assert!(ui
        .toasts
        .current()
        .is_some_and(|t| t.message.starts_with("Copied selection (")));
    assert!(ui.drag_selection.has_selection());

    // `y` copies in read mode, but stays text input inside the JQL bar.
    let act = selection_key(&mut ui, KeyCode::Char('y'), KeyModifiers::NONE);
    assert_eq!(act, Some(Action::CopySelection));
    dispatch(act.unwrap(), &mut app, &mut ui);
    assert!(ui.pending_osc52.take().is_some());
    ui.focus = PaneFocus::JqlBar;
    assert_eq!(
        selection_key(&mut ui, KeyCode::Char('y'), KeyModifiers::NONE),
        Some(Action::Input('y'))
    );
    ui.focus = PaneFocus::Main;

    // Esc clears the selection and is consumed.
    let act = selection_key(&mut ui, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(act, Some(Action::ClearSelection));
    dispatch(act.unwrap(), &mut app, &mut ui);
    assert!(!ui.drag_selection.has_selection());
    assert_eq!(
        selection_key(&mut ui, KeyCode::Char('c'), KeyModifiers::CONTROL),
        Some(Action::Quit)
    );

    // A new click, tab switch or overlay open each drop a committed selection.
    let select = |app: &mut AppState, ui: &mut UiState| {
        for act in [
            Action::MouseClick {
                row: anchor_row,
                col: anchor_col,
            },
            Action::MouseDrag {
                row: anchor_row,
                col: anchor_col + 8,
            },
            Action::MouseUp {
                row: anchor_row,
                col: anchor_col + 8,
            },
        ] {
            dispatch(act, app, ui);
        }
        assert!(ui.drag_selection.has_selection());
    };
    select(&mut app, &mut ui);
    for act in [
        Action::MouseClick {
            row: anchor_row,
            col: anchor_col,
        },
        Action::MouseUp {
            row: anchor_row,
            col: anchor_col,
        },
    ] {
        dispatch(act, &mut app, &mut ui);
    }
    assert_eq!(
        ui.drag_selection,
        bitefoundry_tui_mouse::DragSelectionState::Idle
    );
    assert!(ui.overlays.is_empty());
    select(&mut app, &mut ui);
    ui.push_overlay(Overlay::Help);
    assert!(!ui.drag_selection.has_selection());
    ui.pop_overlay();
    select(&mut app, &mut ui);
    switch_tab(WorkspaceTab::Board, &mut app, &mut ui);
    assert!(!ui.drag_selection.has_selection());
}

#[tokio::test]
async fn drag_selection_edge_scroll_copies_offscreen_lines() {
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};

    let (mut app, mut ui, _dir) = test_app_and_ui();
    ui.active_tab = WorkspaceTab::Issues;
    if let Some(issue) = app.active_issue.as_mut() {
        issue.description_markdown = (0..80)
            .map(|i| format!("Row{i:02} text"))
            .collect::<Vec<_>>()
            .join("\n\n");
    }
    let backend = ratatui::backend::TestBackend::new(120, 36);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    draw_test_frame(&mut terminal, &app, &mut ui);
    let detail = ui
        .hitmap
        .region_of(HitTarget::DetailPane)
        .expect("DetailPane registered");
    let (_, track) = ui
        .hitmap
        .scrollbar_within(detail)
        .expect("long inspector registers a scrollbar");
    let row_text = |terminal: &ratatui::Terminal<ratatui::backend::TestBackend>, y: u16| {
        let buf = terminal.backend().buffer();
        (detail.x..track.x)
            .map(|x| buf[(x, y)].symbol())
            .collect::<String>()
    };

    // Scroll until "Row00" is the first visible body line.
    let mut start_col = None;
    for scroll in 0..300u16 {
        ui.issue_ui.detail_scroll = scroll;
        draw_test_frame(&mut terminal, &app, &mut ui);
        if let Some(idx) = row_text(&terminal, track.y).find("Row00") {
            start_col = Some(detail.x + idx as u16);
            break;
        }
    }
    let start_col = start_col.expect("Row00 reachable by scrolling");
    let start_scroll = ui.issue_ui.detail_scroll;

    dispatch(
        Action::MouseClick {
            row: track.y,
            col: start_col,
        },
        &mut app,
        &mut ui,
    );
    draw_test_frame(&mut terminal, &app, &mut ui);
    // Dragging below the body edge auto-scrolls one line per drag event.
    let below = track.bottom();
    for _ in 0..5 {
        dispatch(
            Action::MouseDrag {
                row: below,
                col: start_col + 4,
            },
            &mut app,
            &mut ui,
        );
        draw_test_frame(&mut terminal, &app, &mut ui);
    }
    assert_eq!(ui.issue_ui.detail_scroll, start_scroll + 5);
    assert!(!row_text(&terminal, track.y).contains("Row00"));
    dispatch(
        Action::MouseUp {
            row: below,
            col: start_col + 4,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.drag_selection.has_selection());
    assert!(ui.pending_osc52.is_none());

    let text = ui.drag_selection.selected_text().expect("offscreen text");
    assert!(text.starts_with("Row00 text"), "{text}");
    assert_eq!(text.lines().count(), usize::from(track.height) + 5);

    // Scrolling back up re-projects the committed highlight onto the Row00 line.
    ui.issue_ui.detail_scroll = start_scroll;
    draw_test_frame(&mut terminal, &app, &mut ui);
    assert!(terminal.backend().buffer()[(start_col, track.y)]
        .modifier
        .contains(ratatui::style::Modifier::REVERSED));

    let act = selection_key(&mut ui, KeyCode::Char('c'), KeyModifiers::CONTROL).unwrap();
    assert!(!dispatch(act, &mut app, &mut ui));
    assert_eq!(
        ui.pending_osc52.take(),
        Some(bitefoundry_tui_mouse::encode_osc52_auto(&text))
    );
}

#[tokio::test]
async fn status_bar_mouse_off_pill_toggles_capture_and_tab_hint_is_unbracketed() {
    let (mut app, mut ui, _dir) = test_app_and_ui();
    assert!(!ui.hover.toggle_capture());

    let backend = ratatui::backend::TestBackend::new(160, 36);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    draw_test_frame(&mut terminal, &app, &mut ui);
    let status: String = (0..160)
        .map(|x| terminal.backend().buffer()[(x, 35)].symbol())
        .collect();
    assert!(status.contains("[Alt+M] Mouse: OFF"), "{status}");
    assert!(status.contains("Tab Pane"), "{status}");
    assert!(
        !status.contains("[Tab]") && !status.contains("[1-6]"),
        "{status}"
    );

    let pill = ui
        .hitmap
        .region_of(HitTarget::Button(ButtonId::ToggleMouseCapture))
        .expect("Mouse: OFF pill is clickable");
    dispatch(
        Action::MouseClick {
            row: pill.y,
            col: pill.x + 1,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.hover.capture_enabled);
    assert_eq!(ui.pending_mouse_capture.take(), Some(true));
}

#[tokio::test]
async fn click_tracker_450ms_window_and_kanban_double_click() {
    use bitefoundry_tui_mouse::ClickKind;
    use ratatui::layout::Position;
    use std::time::{Duration, Instant};

    let (mut app, mut ui, _dir) = test_app_and_ui();
    let t0 = Instant::now();
    assert_eq!(
        ui.clicks.record_at(Position::new(10, 5), t0),
        ClickKind::Single
    );
    // ±1 col within 450ms -> Double
    assert_eq!(
        ui.clicks
            .record_at(Position::new(11, 5), t0 + Duration::from_millis(200)),
        ClickKind::Double
    );
    // Triple within window
    assert_eq!(
        ui.clicks
            .record_at(Position::new(10, 5), t0 + Duration::from_millis(350)),
        ClickKind::Triple
    );
    // Beyond 450ms -> resets to Single
    assert_eq!(
        ui.clicks
            .record_at(Position::new(10, 5), t0 + Duration::from_millis(900)),
        ClickKind::Single
    );

    // Kanban card double-click jumps to Issues tab via ClickTracker.
    ui.active_tab = WorkspaceTab::Board;
    ui.clicks.reset();
    ui.hitmap.clear();
    ui.hitmap.add(
        Rect::new(30, 5, 24, 4),
        HitTarget::KanbanCard { col: 0, row: 0 },
    );
    dispatch(Action::MouseClick { row: 6, col: 35 }, &mut app, &mut ui);
    assert_eq!(ui.active_tab, WorkspaceTab::Board);
    dispatch(Action::MouseClick { row: 6, col: 36 }, &mut app, &mut ui);
    assert_eq!(ui.active_tab, WorkspaceTab::Issues);
}

#[tokio::test]
async fn pane_divider_drag_resizes_nav_and_right_drawer_with_clamping() {
    use crate::ui::hitmap::DividerId;

    let (mut app, mut ui, _dir) = test_app_and_ui();
    ui.active_tab = WorkspaceTab::Board;
    ui.show_nav_rail = true;
    ui.board_ui.drawer_open = true;

    let backend = ratatui::backend::TestBackend::new(120, 36);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();

    // Default layout untouched before any drag.
    assert_eq!(ui.last_nav_width, 28);
    let initial_drawer = ui.last_drawer_width;
    assert!(initial_drawer >= 34);

    // Grab left NavRail divider (`x = 28`) and drag right by 8 cells.
    let nav_div = ui
        .hitmap
        .region_of(HitTarget::PaneDivider(DividerId::NavRail))
        .expect("NavRail divider hit target registered");
    let start_col = nav_div.x + 1;
    dispatch(
        Action::MouseClick {
            row: nav_div.y + 4,
            col: start_col,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.divider_drag.active_id(), Some(DividerId::NavRail));
    dispatch(
        Action::MouseDrag {
            row: nav_div.y + 4,
            col: start_col + 8,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.nav_width_override, Some(36));
    // Clamp at min (16) and max (term_width / 2 = 60).
    dispatch(
        Action::MouseDrag {
            row: nav_div.y + 4,
            col: 0,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.nav_width_override, Some(16));
    dispatch(
        Action::MouseDrag {
            row: nav_div.y + 4,
            col: 110,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.nav_width_override, Some(60));
    dispatch(
        Action::MouseDrag {
            row: nav_div.y + 4,
            col: start_col + 6,
        },
        &mut app,
        &mut ui,
    );
    dispatch(
        Action::MouseUp {
            row: nav_div.y + 4,
            col: start_col + 6,
        },
        &mut app,
        &mut ui,
    );
    assert!(!ui.divider_drag.is_dragging());
    assert_eq!(ui.nav_width_override, Some(34));

    // Redraw confirms resized nav width took effect and right drawer divider is draggable.
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    assert_eq!(ui.last_nav_width, 34);

    let drawer_div = ui
        .hitmap
        .region_of(HitTarget::PaneDivider(DividerId::RightDrawer))
        .expect("RightDrawer divider hit target registered");
    let d_col = drawer_div.x + 1;
    dispatch(
        Action::MouseClick {
            row: drawer_div.y + 4,
            col: d_col,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.divider_drag.active_id(), Some(DividerId::RightDrawer));
    // Dragging left widens the right drawer (`update_reversed`).
    dispatch(
        Action::MouseDrag {
            row: drawer_div.y + 4,
            col: d_col.saturating_sub(6),
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.drawer_width_override, Some(initial_drawer + 6));
    dispatch(
        Action::MouseUp {
            row: drawer_div.y + 4,
            col: d_col.saturating_sub(6),
        },
        &mut app,
        &mut ui,
    );
    assert!(!ui.divider_drag.is_dragging());
}

#[tokio::test]
async fn scrollbar_click_thumb_drag_and_alt_m_capture_toggle() {
    use crate::ui::hitmap::ScrollbarId;

    let (mut app, mut ui, _dir) = test_app_and_ui();
    ui.active_tab = WorkspaceTab::Issues;
    if let Some(issue) = app.active_issue.as_mut() {
        issue.description_markdown = (0..80)
            .map(|i| format!("Line {i}: Detailed engineering specification paragraph"))
            .collect::<Vec<_>>()
            .join("\n\n");
    }

    let backend = ratatui::backend::TestBackend::new(120, 28);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();

    assert!(ui.issue_ui.detail_max_scroll > 20);
    let sb_rect = ui
        .hitmap
        .hit_rect_matching(10, 119, |t| {
            matches!(
                t,
                HitTarget::Scrollbar {
                    id: ScrollbarId::IssueDetail,
                    ..
                }
            )
        })
        .expect("IssueDetail scrollbar track registered on rightmost column");

    // Click near bottom of track (below thumb) -> pages down.
    dispatch(
        Action::MouseClick {
            row: sb_rect.bottom().saturating_sub(1),
            col: sb_rect.x,
        },
        &mut app,
        &mut ui,
    );
    let after_page = ui.issue_ui.detail_scroll;
    assert!(after_page > 0);

    // Re-draw so thumb geometry reflects new scroll, then grab thumb and drag to bottom.
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    let Some(HitTarget::Scrollbar {
        id: ScrollbarId::IssueDetail,
        geom,
    }) = ui.hitmap.hit(sb_rect.y, sb_rect.x)
    else {
        panic!("expected IssueDetail scrollbar target");
    };
    dispatch(
        Action::MouseClick {
            row: geom.thumb_top,
            col: sb_rect.x,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(
        ui.scrollbar_drag.active_id(),
        Some(ScrollbarId::IssueDetail)
    );
    dispatch(
        Action::MouseDrag {
            row: sb_rect.bottom().saturating_sub(1),
            col: sb_rect.x,
        },
        &mut app,
        &mut ui,
    );
    assert_eq!(ui.issue_ui.detail_scroll, ui.issue_ui.detail_max_scroll);
    dispatch(
        Action::MouseUp {
            row: sb_rect.bottom().saturating_sub(1),
            col: sb_rect.x,
        },
        &mut app,
        &mut ui,
    );
    assert!(!ui.scrollbar_drag.is_dragging());

    // Alt+M toggles mouse capture OFF then ON and queues terminal mode transition.
    assert!(ui.hover.capture_enabled);
    dispatch(Action::ToggleMouseCapture, &mut app, &mut ui);
    assert!(!ui.hover.capture_enabled);
    assert_eq!(ui.pending_mouse_capture.take(), Some(false));
    dispatch(Action::ToggleMouseCapture, &mut app, &mut ui);
    assert!(ui.hover.capture_enabled);
    assert_eq!(ui.pending_mouse_capture.take(), Some(true));
}

#[tokio::test]
async fn wave_s2_pane_zoom_with_z_korean_ime_esc_and_input_guard() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui, _dir) = test_app_and_ui();
    switch_tab(WorkspaceTab::Issues, &mut app, &mut ui);
    ui.focus = PaneFocus::Nav;
    assert_eq!(ui.zoomed_pane, None);

    // `z` toggles zoom on Jira issue inspector
    let act_z = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_z, Action::ToggleZoom);
    dispatch(act_z, &mut app, &mut ui);
    assert_eq!(ui.zoomed_pane, Some(PaneFocus::Main));

    // Render zoomed frame and verify ZOOM indicator + [z] Unzoom hint + single full-width pane
    let backend = TestBackend::new(120, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(text.contains("ZOOM"), "zoomed frame must show ZOOM badge");
    assert!(
        text.contains("[z] Unzoom"),
        "zoomed frame must show [z] Unzoom hint"
    );
    assert_eq!(ui.last_nav_width, 0, "zoomed frame must hide nav rail");

    // `Esc` unzooms when no overlay/leader is open
    let act_esc = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_esc, Action::Unzoom);
    dispatch(act_esc, &mut app, &mut ui);
    assert_eq!(ui.zoomed_pane, None);

    // Korean 2-beolsik `ㅋ` normalizes to `z` and toggles zoom on Confluence too
    switch_tab(WorkspaceTab::Confluence, &mut app, &mut ui);
    let act_kor = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅋ'), KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_kor, Action::ToggleZoom);
    dispatch(act_kor, &mut app, &mut ui);
    assert_eq!(ui.zoomed_pane, Some(PaneFocus::Main));

    // `Z` (Shift+z) unzooms
    let act_shift_z = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('Z'), KeyModifiers::SHIFT),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_shift_z, Action::ToggleZoom);
    dispatch(act_shift_z, &mut app, &mut ui);
    assert_eq!(ui.zoomed_pane, None);

    // While typing in JQL bar, `z` is plain text input, NEVER zoom!
    switch_tab(WorkspaceTab::Issues, &mut app, &mut ui);
    ui.focus = PaneFocus::JqlBar;
    let act_text_z = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_text_z, Action::Input('z'));
    dispatch(act_text_z, &mut app, &mut ui);
    assert_eq!(ui.zoomed_pane, None);
}

#[tokio::test]
async fn wave_s2_list_focus_preview_scroll_and_korean_ime() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (mut app, mut ui, _dir) = test_app_and_ui();
    ui.term_height = 40;

    // 1. Jira Issues tab (focus stays on PaneFocus::Nav)
    switch_tab(WorkspaceTab::Issues, &mut app, &mut ui);
    ui.focus = PaneFocus::Nav;
    ui.issue_ui.detail_max_scroll = 100;
    ui.issue_ui.detail_scroll = 0;

    // Shift+J -> +3 lines
    let act_j = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('J'), KeyModifiers::SHIFT),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_j, Action::PreviewScrollDown);
    dispatch(act_j, &mut app, &mut ui);
    assert_eq!(ui.issue_ui.detail_scroll, 3);
    assert_eq!(ui.focus, PaneFocus::Nav);

    // Korean Shift+ㅓ -> +3 lines (total 6)
    let act_kor_j = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅓ'), KeyModifiers::SHIFT),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_kor_j, Action::PreviewScrollDown);
    dispatch(act_kor_j, &mut app, &mut ui);
    assert_eq!(ui.issue_ui.detail_scroll, 6);
    assert_eq!(ui.focus, PaneFocus::Nav);

    // Shift+K / Korean Shift+ㅏ -> -3 lines each
    let act_k = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('K'), KeyModifiers::SHIFT),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_k, Action::PreviewScrollUp);
    dispatch(act_k, &mut app, &mut ui);
    assert_eq!(ui.issue_ui.detail_scroll, 3);

    let act_kor_k = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅏ'), KeyModifiers::SHIFT),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_kor_k, Action::PreviewScrollUp);
    dispatch(act_kor_k, &mut app, &mut ui);
    assert_eq!(ui.issue_ui.detail_scroll, 0);
    assert_eq!(ui.focus, PaneFocus::Nav);

    // 2. Confluence tab: Ctrl+D / Ctrl+U (and Korean Ctrl+ㅇ / Ctrl+ㅕ) half-page preview scroll
    switch_tab(WorkspaceTab::Confluence, &mut app, &mut ui);
    ui.focus = PaneFocus::Nav;
    ui.confluence_ui.reader_max_scroll = 120;
    ui.confluence_ui.reader_scroll = 0;

    let half_page = (ui.term_height.saturating_sub(4) / 2).max(4);
    let act_cd = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_cd, Action::PreviewScrollHalfPageDown);
    dispatch(act_cd, &mut app, &mut ui);
    assert_eq!(ui.confluence_ui.reader_scroll, half_page);
    assert_eq!(ui.focus, PaneFocus::Nav);

    let act_kor_cd = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅇ'), KeyModifiers::CONTROL),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_kor_cd, Action::PreviewScrollHalfPageDown);
    dispatch(act_kor_cd, &mut app, &mut ui);
    assert_eq!(ui.confluence_ui.reader_scroll, half_page * 2);

    let act_kor_cu = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅕ'), KeyModifiers::CONTROL),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_kor_cu, Action::PreviewScrollHalfPageUp);
    dispatch(act_kor_cu, &mut app, &mut ui);
    assert_eq!(ui.confluence_ui.reader_scroll, half_page);
    assert_eq!(ui.focus, PaneFocus::Nav);
}

#[tokio::test]
async fn wave_s2_which_key_leaders_g_and_y_with_korean_ime_and_popup_render() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui, _dir) = test_app_and_ui();
    switch_tab(WorkspaceTab::Board, &mut app, &mut ui);

    // Press `g` -> opens pending leader `'g'` and renders docked `which-key` popup
    let act_g = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_g, Action::BeginLeader('g'));
    dispatch(act_g, &mut app, &mut ui);
    assert_eq!(ui.leader.map(|l| l.leader), Some('g'));

    let backend = TestBackend::new(120, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    let popup_text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(popup_text.contains("g · Go"), "popup:\n{popup_text}");
    assert!(
        popup_text.contains("Go to Confluence Wiki"),
        "popup:\n{popup_text}"
    );
    let esc_hint = if ui.theme.supports_tonal_surfaces() {
        "Esc Cancel"
    } else {
        "[Esc] Cancel"
    };
    assert!(popup_text.contains(esc_hint), "popup:\n{popup_text}");

    // `gc` -> Confluence tab
    let act_c = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_c, Action::LeaderChord('c'));
    dispatch(act_c, &mut app, &mut ui);
    assert_eq!(ui.leader, None);
    assert_eq!(ui.active_tab, WorkspaceTab::Confluence);

    // `gd` -> Detail/Reader focus, `gs` -> Sidebar focus
    dispatch(Action::BeginLeader('g'), &mut app, &mut ui);
    dispatch(Action::LeaderChord('d'), &mut app, &mut ui);
    assert_eq!(ui.focus, PaneFocus::Main);

    dispatch(Action::BeginLeader('g'), &mut app, &mut ui);
    dispatch(Action::LeaderChord('s'), &mut app, &mut ui);
    assert_eq!(ui.focus, PaneFocus::Nav);

    // Korean `ㅎ` (`g`) + `ㅓ` (`j`) -> Jira Issues tab
    let act_kor_g = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅎ'), KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_kor_g, Action::BeginLeader('g'));
    dispatch(act_kor_g, &mut app, &mut ui);
    let act_kor_j = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅓ'), KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_kor_j, Action::LeaderChord('j'));
    dispatch(act_kor_j, &mut app, &mut ui);
    assert_eq!(ui.active_tab, WorkspaceTab::Issues);

    // `gg` jumps to top, `G` jumps to bottom
    ui.issue_ui.detail_max_scroll = 50;
    ui.issue_ui.detail_scroll = 25;
    dispatch(Action::BeginLeader('g'), &mut app, &mut ui);
    dispatch(Action::LeaderChord('g'), &mut app, &mut ui);
    assert_eq!(ui.issue_ui.detail_scroll, 0);
    dispatch(Action::GoBottom, &mut app, &mut ui);
    assert_eq!(ui.issue_ui.detail_scroll, 50);

    // `y` leader chords: `yl` (URL), `yi` (Issue Key), `ym` / `yy` (Markdown body)
    dispatch(Action::BeginLeader('y'), &mut app, &mut ui);
    dispatch(Action::LeaderChord('l'), &mut app, &mut ui);
    assert!(ui.toasts.current().is_some_and(|t| t
        .message
        .contains("https://acme.atlassian.net/browse/ATL-42")));
    assert!(ui.pending_osc52.take().is_some());

    dispatch(Action::BeginLeader('y'), &mut app, &mut ui);
    dispatch(Action::LeaderChord('i'), &mut app, &mut ui);
    assert!(ui
        .toasts
        .current()
        .is_some_and(|t| t.message.contains("ATL-42")));

    dispatch(Action::BeginLeader('y'), &mut app, &mut ui);
    dispatch(Action::LeaderChord('y'), &mut app, &mut ui);
    assert!(ui
        .toasts
        .current()
        .is_some_and(|t| t.message.contains("Copied Issue Markdown")));

    // `Esc` cancels active leader without opening or closing anything else
    dispatch(Action::BeginLeader('y'), &mut app, &mut ui);
    assert!(ui.leader.is_some());
    let act_cancel = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_cancel, Action::CancelLeader);
    dispatch(act_cancel, &mut app, &mut ui);
    assert!(ui.leader.is_none());
}

#[tokio::test]
async fn wave_s2_destructive_confirm_flow_for_issue_and_page_delete() {
    use bitefoundry_tui_chrome::ConfirmFriction;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (mut app, mut ui, _dir) = test_app_and_ui();
    switch_tab(WorkspaceTab::Issues, &mut app, &mut ui);

    // Press Delete -> opens destructive Shift+Y confirm modal with blast radius
    let act_del = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE),
        &mut ui,
    )
    .unwrap();
    assert_eq!(act_del, Action::RequestDeleteItem);
    dispatch(act_del, &mut app, &mut ui);

    match ui.overlays.last() {
        Some(Overlay::Confirm(dlg)) => {
            assert_eq!(dlg.spec.friction, ConfirmFriction::DestructiveUppercaseY);
            assert!(dlg.spec.blast_radius.len() >= 2);
        }
        other => panic!("expected destructive Confirm overlay, got {other:?}"),
    }

    // Enter, lowercase 'y', and unshifted Korean 'ㅛ' are IGNORED (modal stays open!)
    for ignored_key in [
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::NONE),
    ] {
        let act = crate::ui::event::resolve_key_with_leader(ignored_key, &mut ui).unwrap();
        dispatch(act, &mut app, &mut ui);
        assert!(
            matches!(ui.overlays.last(), Some(Overlay::Confirm(_))),
            "key {ignored_key:?} must NOT confirm destructive modal"
        );
    }

    // Korean Shift+ㅛ confirms and closes the modal!
    let act_confirm = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::SHIFT),
        &mut ui,
    )
    .unwrap();
    dispatch(act_confirm, &mut app, &mut ui);
    assert!(ui.overlays.is_empty());
}

#[tokio::test]
async fn wave_s2_four_color_tiers_and_ascii_icons_render_cleanly() {
    use bitefoundry_tui_chrome::{IconSet, ASCII_ICONS, UNICODE_ICONS};
    use ratatui::{backend::TestBackend, Terminal};

    assert_eq!(IconSet::resolve_with_env(true, None, None), ASCII_ICONS);
    assert_eq!(
        IconSet::resolve_with_env(false, Some("1"), None),
        ASCII_ICONS
    );
    assert_eq!(
        IconSet::resolve_with_env(false, None, Some("dumb")),
        ASCII_ICONS
    );
    assert_eq!(IconSet::resolve_with_env(false, None, None), UNICODE_ICONS);

    let (mut app, mut ui, _dir) = test_app_and_ui();
    let themes = [
        crate::ui::theme::Theme::midnight_dark(),
        crate::ui::theme::Theme::ansi256(),
        crate::ui::theme::Theme::ansi16(),
        crate::ui::theme::Theme::no_color(),
    ];

    let backend = TestBackend::new(120, 32);
    let mut terminal = Terminal::new(backend).unwrap();

    for theme in themes {
        for icons in [UNICODE_ICONS, ASCII_ICONS] {
            ui.theme = theme.clone();
            ui.icons = icons;
            for tab in [
                WorkspaceTab::Board,
                WorkspaceTab::Issues,
                WorkspaceTab::Confluence,
            ] {
                switch_tab(tab, &mut app, &mut ui);
                ui.zoomed_pane = Some(PaneFocus::Main);
                terminal
                    .draw(|f| {
                        let _ = crate::ui::draw(f, &app, &mut ui);
                    })
                    .unwrap();
                let rendered: String = terminal
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .map(|c| c.symbol())
                    .collect();
                assert!(rendered.contains("ZOOM"));
                if icons == ASCII_ICONS {
                    assert!(
                        rendered.contains("[Z] ZOOM"),
                        "ASCII icons must render [Z] ZOOM: {rendered}"
                    );
                    assert!(
                        !rendered.contains('⤢'),
                        "ASCII icons must not render Unicode zoom glyph"
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn kanban_card_drag_and_drop_transitions_column_and_rejects_same_column() {
    use crate::models::{IssueStatus, IssueTransition, StatusCategory};
    use crate::ui::app::{match_kanban_column_transition, KanbanTransitionMatch};
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui, _dir) = test_app_and_ui();
    ui.active_tab = WorkspaceTab::Board;
    ui.board_ui.drawer_open = false;

    let backend = TestBackend::new(120, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();

    let card_rect = ui
        .hitmap
        .region_of(HitTarget::KanbanCard { col: 0, row: 0 })
        .expect("Kanban card 0,0 must be registered");
    let col0_rect = ui
        .hitmap
        .region_of(HitTarget::KanbanColumn(0))
        .expect("Kanban column 0 must be registered");
    let col1_rect = ui
        .hitmap
        .region_of(HitTarget::KanbanColumn(1))
        .expect("Kanban column 1 must be registered");

    // 1. Plain Down(Left) on KanbanCard arms item_drag and does NOT arm drag_selection.
    dispatch(
        Action::MouseClick {
            row: card_rect.y + 1,
            col: card_rect.x + 2,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_pending());
    assert!(!ui.drag_selection.is_pending() && !ui.drag_selection.is_active());

    // 2. Dragging within same column marks feedback invalid and releasing does NOT transition.
    dispatch(
        Action::MouseDrag {
            row: col0_rect.y + 1,
            col: card_rect.x + 6,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_active());
    assert!(ui.item_drag.active_feedback().is_some_and(|fb| !fb.valid));
    dispatch(
        Action::MouseUp {
            row: col0_rect.y + 1,
            col: card_rect.x + 6,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert_eq!(app.board_issues[0].status.name, "To Do");

    // 3. Dragging onto column 1 ("In Progress") shows valid feedback, renders overlay, and transitions on drop.
    ui.clicks.reset();
    dispatch(
        Action::MouseClick {
            row: card_rect.y + 1,
            col: card_rect.x + 2,
        },
        &mut app,
        &mut ui,
    );
    dispatch(
        Action::MouseDrag {
            row: col1_rect.y + 3,
            col: col1_rect.x + 4,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_active());
    let fb = ui.item_drag.active_feedback().expect("drop feedback");
    assert!(fb.valid);
    assert_eq!(fb.label, "In Progress");

    // Rendering while active must draw the ghost / drop indicator cleanly without collapsing columns.
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    assert!(
        !ui.board_ui.drawer_open,
        "starting a card drag must not force-open the drawer and hide destination columns"
    );

    dispatch(
        Action::MouseUp {
            row: col1_rect.y + 3,
            col: col1_rect.x + 4,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert_eq!(app.board_issues[0].status.name, "In Progress");
    assert_eq!(
        app.board_issues[0].status.category,
        StatusCategory::InProgress
    );
    assert_eq!(ui.board_ui.selected_col, 1);

    // 4. Alt+Click on KanbanCard arms drag_selection instead of item_drag.
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();
    let moved_card = ui
        .hitmap
        .region_of(HitTarget::KanbanCard { col: 1, row: 0 })
        .expect("moved card in col 1");
    ui.clicks.reset();
    dispatch(
        Action::MouseAltClick {
            row: moved_card.y,
            col: moved_card.x + 1,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert!(ui.drag_selection.is_pending());

    // 5. Verify transition matcher (exact, category fallback, ambiguous, disallowed) & rollback.
    let tr_prog = IssueTransition {
        id: "21".into(),
        name: "Start Progress".into(),
        to_status: IssueStatus {
            id: "3".into(),
            name: "In Progress".into(),
            category: StatusCategory::InProgress,
        },
    };
    let tr_review = IssueTransition {
        id: "22".into(),
        name: "In Review".into(),
        to_status: IssueStatus {
            id: "4".into(),
            name: "In Review".into(),
            category: StatusCategory::InProgress,
        },
    };
    let tr_done = IssueTransition {
        id: "31".into(),
        name: "Done".into(),
        to_status: IssueStatus {
            id: "5".into(),
            name: "Done".into(),
            category: StatusCategory::Done,
        },
    };
    assert_eq!(
        match_kanban_column_transition(
            &[tr_prog.clone(), tr_done.clone()],
            "In Progress",
            StatusCategory::InProgress,
            &[],
            &[],
        ),
        KanbanTransitionMatch::Exact(tr_prog.clone())
    );
    assert_eq!(
        match_kanban_column_transition(
            &[tr_prog.clone(), tr_review.clone()],
            "Active Work",
            StatusCategory::InProgress,
            &[],
            &[],
        ),
        KanbanTransitionMatch::Ambiguous(vec![tr_prog.clone(), tr_review.clone()])
    );
    assert_eq!(
        match_kanban_column_transition(
            std::slice::from_ref(&tr_prog),
            "Done",
            StatusCategory::Done,
            &[],
            &[],
        ),
        KanbanTransitionMatch::Disallowed
    );

    // Ambiguous message rolls back optimistic status and opens transition picker.
    app.handle_ui_msg(
        &mut ui,
        UiMsg::KanbanDropAmbiguous {
            site_id: app.client.site_id().to_string(),
            key: "ATL-42".into(),
            previous_status: Some(IssueStatus {
                id: "1".into(),
                name: "To Do".into(),
                category: StatusCategory::Todo,
            }),
            column_title: "Active Work".into(),
            transitions: vec![tr_prog, tr_review],
        },
    );
    assert_eq!(app.board_issues[0].status.name, "To Do");
    assert!(matches!(ui.overlays.last(), Some(Overlay::Transition(_))));
}

#[tokio::test]
async fn confluence_page_drag_and_drop_moves_parent_and_rejects_invalid_targets() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui, _dir) = test_app_and_ui();
    ui.active_tab = WorkspaceTab::Confluence;
    let site = app.tree_site(&ui);

    let root_a = PageSummary {
        id: "100".into(),
        space_key: "ENG".into(),
        title: "Root A".into(),
        parent_id: None,
        version_number: 2,
        has_children: Some(true),
        ..Default::default()
    };
    let child_a1 = PageSummary {
        id: "101".into(),
        space_key: "ENG".into(),
        title: "Child A1".into(),
        parent_id: Some("100".into()),
        version_number: 3,
        has_children: Some(false),
        ..Default::default()
    };
    let root_b = PageSummary {
        id: "200".into(),
        space_key: "ENG".into(),
        title: "Root B".into(),
        parent_id: None,
        version_number: 4,
        has_children: Some(false),
        ..Default::default()
    };
    let cross_space = PageSummary {
        id: "300".into(),
        space_key: "OPS".into(),
        title: "Ops Page".into(),
        parent_id: None,
        version_number: 1,
        has_children: Some(false),
        ..Default::default()
    };

    app.root_pages_by_space.insert(
        SiteKey::new(&site, "ENG"),
        vec![root_a.clone(), root_b.clone(), cross_space],
    );
    app.page_children_map
        .insert(SiteKey::new(&site, "100"), vec![child_a1.clone()]);
    app.page_children_map
        .insert(SiteKey::new(&site, "200"), Vec::new());
    app.expanded_pages.insert(SiteKey::new(&site, "100"));

    let backend = TestBackend::new(120, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();

    // Flattened rows: 0=Root A, 1=Child A1, 2=Root B, 3=Ops Page
    let r0 = ui.hitmap.region_of(HitTarget::TreeRow(0)).expect("Root A");
    let r1 = ui
        .hitmap
        .region_of(HitTarget::TreeRow(1))
        .expect("Child A1");
    let r2 = ui.hitmap.region_of(HitTarget::TreeRow(2)).expect("Root B");
    let r3 = ui
        .hitmap
        .region_of(HitTarget::TreeRow(3))
        .expect("Ops Page");

    // 1. Self-drop on Root A is invalid.
    dispatch(
        Action::MouseClick {
            row: r0.y,
            col: r0.x + 8,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_pending());
    assert!(!ui.drag_selection.is_pending());
    dispatch(
        Action::MouseDrag {
            row: r0.y,
            col: r0.x + 12,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.active_feedback().is_some_and(|fb| !fb.valid));

    // 2. Cycle drop (Root A -> own child Child A1) is invalid.
    dispatch(
        Action::MouseDrag {
            row: r1.y,
            col: r1.x + 8,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.active_feedback().is_some_and(|fb| !fb.valid));

    // 3. Cross-space drop (Root A [ENG] -> Ops Page [OPS]) is invalid.
    dispatch(
        Action::MouseDrag {
            row: r3.y,
            col: r3.x + 8,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.active_feedback().is_some_and(|fb| !fb.valid));
    dispatch(
        Action::MouseUp {
            row: r3.y,
            col: r3.x + 8,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());

    // 4. Same-parent drop (Child A1 -> Root A) is invalid.
    ui.clicks.reset();
    dispatch(
        Action::MouseClick {
            row: r1.y,
            col: r1.x + 8,
        },
        &mut app,
        &mut ui,
    );
    dispatch(
        Action::MouseDrag {
            row: r0.y,
            col: r0.x + 12,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.active_feedback().is_some_and(|fb| !fb.valid));
    dispatch(
        Action::MouseUp {
            row: r0.y,
            col: r0.x + 12,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());

    // 5. Valid drop: Child A1 -> Root B moves Child A1 under Root B and updates tree!
    ui.clicks.reset();
    dispatch(
        Action::MouseClick {
            row: r1.y,
            col: r1.x + 8,
        },
        &mut app,
        &mut ui,
    );
    dispatch(
        Action::MouseDrag {
            row: r2.y,
            col: r2.x + 10,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.active_feedback().is_some_and(|fb| fb.valid));
    dispatch(
        Action::MouseUp {
            row: r2.y,
            col: r2.x + 10,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert_eq!(
        ui.tasks.first_running().map(|t| t.label.as_str()),
        Some("Move page #101")
    );

    // Completing the async move via UiMsg::PageMoved updates the tree cleanly.
    let mut moved_summary = child_a1;
    moved_summary.parent_id = Some("200".into());
    app.handle_ui_msg(
        &mut ui,
        UiMsg::PageMoved {
            site_id: site.clone(),
            space_key: "ENG".into(),
            page_id: "101".into(),
            title: "Child A1".into(),
            old_parent_id: Some("100".into()),
            new_parent_id: "200".into(),
            new_parent_title: "Root B".into(),
            updated: moved_summary,
            task_label: "Move page #101".into(),
        },
    );
    let b_children = app
        .page_children_map
        .get(&SiteKey::new(&site, "200"))
        .expect("Root B should now have Child A1");
    assert_eq!(b_children.len(), 1);
    assert_eq!(b_children[0].id, "101");
    assert_eq!(b_children[0].parent_id.as_deref(), Some("200"));
    assert!(app
        .page_children_map
        .get(&SiteKey::new(&site, "100"))
        .is_some_and(Vec::is_empty));
}

#[tokio::test]
async fn item_drag_cancels_on_esc_right_click_and_overlay_open() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui, _dir) = test_app_and_ui();
    ui.active_tab = WorkspaceTab::Board;
    ui.board_ui.drawer_open = false;

    let backend = TestBackend::new(120, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let _ = crate::ui::draw(f, &app, &mut ui);
        })
        .unwrap();

    let card_rect = ui
        .hitmap
        .region_of(HitTarget::KanbanCard { col: 0, row: 0 })
        .expect("card");
    let col1_rect = ui
        .hitmap
        .region_of(HitTarget::KanbanColumn(1))
        .expect("col 1");

    // 1. Esc cancels active drag without transitioning.
    dispatch(
        Action::MouseClick {
            row: card_rect.y + 1,
            col: card_rect.x + 2,
        },
        &mut app,
        &mut ui,
    );
    dispatch(
        Action::MouseDrag {
            row: col1_rect.y + 3,
            col: col1_rect.x + 4,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_active());
    let esc_act = crate::ui::event::resolve_key_with_leader(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut ui,
    );
    assert_eq!(esc_act, Some(Action::CancelDrag));
    dispatch(esc_act.unwrap(), &mut app, &mut ui);
    assert!(ui.item_drag.is_idle());
    assert_eq!(app.board_issues[0].status.name, "To Do");

    // 2. Right-click cancels active drag without opening context menu.
    ui.clicks.reset();
    dispatch(
        Action::MouseClick {
            row: card_rect.y + 1,
            col: card_rect.x + 2,
        },
        &mut app,
        &mut ui,
    );
    dispatch(
        Action::MouseDrag {
            row: col1_rect.y + 3,
            col: col1_rect.x + 4,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_active());
    dispatch(
        Action::MouseRightClick {
            row: col1_rect.y + 3,
            col: col1_rect.x + 4,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_idle());
    assert!(ui.overlays.is_empty());

    // 3. Pushing an overlay cancels active drag.
    ui.clicks.reset();
    dispatch(
        Action::MouseClick {
            row: card_rect.y + 1,
            col: card_rect.x + 2,
        },
        &mut app,
        &mut ui,
    );
    dispatch(
        Action::MouseDrag {
            row: col1_rect.y + 3,
            col: col1_rect.x + 4,
        },
        &mut app,
        &mut ui,
    );
    assert!(ui.item_drag.is_active());
    ui.push_overlay(Overlay::Help);
    assert!(ui.item_drag.is_idle());
}

#[tokio::test]
async fn wiki_and_issue_detail_text_selection_remains_intact_with_item_drag() {
    use ratatui::{backend::TestBackend, Terminal};

    let (mut app, mut ui, _dir) = test_app_and_ui();
    let backend = TestBackend::new(120, 32);
    let mut terminal = Terminal::new(backend).unwrap();

    for tab in [WorkspaceTab::Issues, WorkspaceTab::Confluence] {
        switch_tab(tab, &mut app, &mut ui);
        ui.pending_osc52 = None;
        terminal
            .draw(|f| {
                let _ = crate::ui::draw(f, &app, &mut ui);
            })
            .unwrap();

        let detail = ui
            .hitmap
            .region_of(HitTarget::DetailPane)
            .expect("DetailPane must be registered");
        let start_row = detail.y + 2;
        let start_col = detail.x + 2;
        dispatch(
            Action::MouseClick {
                row: start_row,
                col: start_col,
            },
            &mut app,
            &mut ui,
        );
        assert!(
            ui.item_drag.is_idle(),
            "{tab:?} detail must not arm item_drag"
        );
        assert!(
            ui.drag_selection.is_pending(),
            "{tab:?} detail must arm drag_selection"
        );
        dispatch(
            Action::MouseDrag {
                row: start_row,
                col: start_col + 12,
            },
            &mut app,
            &mut ui,
        );
        assert!(ui.drag_selection.is_active());
        draw_test_frame(&mut terminal, &app, &mut ui);
        dispatch(
            Action::MouseUp {
                row: start_row,
                col: start_col + 12,
            },
            &mut app,
            &mut ui,
        );
        assert!(ui.drag_selection.has_selection());
        assert!(
            ui.pending_osc52.is_none(),
            "{tab:?} mouse-up must not auto-copy"
        );
        dispatch(Action::CopySelection, &mut app, &mut ui);
        assert!(
            ui.pending_osc52.is_some(),
            "{tab:?} detail drag selection must produce OSC 52 clipboard output on copy"
        );
    }
}

fn posted(text: &str) -> UiMsg {
    UiMsg::CommentAdded {
        site_id: "default".into(),
        issue_key: None,
        page_id: None,
        optimistic_id: None,
        task_label: "Comment on ATL-42".into(),
        submitted_draft: Some(("comment:issue:ATL-42".into(), text.into())),
        result: Ok(()),
    }
}

#[tokio::test]
async fn quit_waits_for_writes_and_applies_success_before_exit() {
    let (mut app, mut ui, dir) = test_app_and_ui();
    let key = "comment:issue:ATL-42";
    app.drafts.set(key, "sent");
    app.save_drafts().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    app.in_flight_writes.push(tokio::spawn(async move {
        wait.await.unwrap();
        tx.send(posted("sent")).unwrap();
    }));
    assert!(!dispatch(Action::Quit, &mut app, &mut ui));
    assert!(ui.quit_after_writes.is_some());
    assert!(!finish_quit(&mut app, &mut ui, &mut rx, false));
    release.send(()).unwrap();
    while !app.in_flight_writes[0].is_finished() {
        tokio::task::yield_now().await;
    }
    assert!(finish_quit(&mut app, &mut ui, &mut rx, false));
    assert!(DraftStore::load_from(&dir.path().join("drafts.json"))
        .unwrap()
        .get(key)
        .is_none());
}

#[tokio::test]
async fn second_quit_or_expired_deadline_exits_with_pending_write() {
    let (mut app, mut ui, _dir) = test_app_and_ui();
    app.in_flight_writes
        .push(tokio::spawn(std::future::pending()));
    assert!(!dispatch(Action::Quit, &mut app, &mut ui));
    assert!(dispatch(Action::Quit, &mut app, &mut ui));
    ui.quit_after_writes = Some(std::time::Instant::now());
    let (_, mut rx) = mpsc::unbounded_channel();
    assert!(finish_quit(&mut app, &mut ui, &mut rx, false));
}

#[tokio::test]
async fn normal_quit_drains_queued_success_and_preserves_newer_draft() {
    let (mut app, mut ui, _dir) = test_app_and_ui();
    let key = "comment:issue:ATL-42";
    app.drafts.set(key, "new");
    app.handle_ui_msg(&mut ui, posted("old"));
    assert_eq!(app.drafts.get(key), Some("new"));
    let (tx, mut rx) = mpsc::unbounded_channel();
    tx.send(posted("new")).unwrap();
    let quit = dispatch(Action::Quit, &mut app, &mut ui);
    assert!(finish_quit(&mut app, &mut ui, &mut rx, quit));
    assert!(app.drafts.get(key).is_none());
}

#[tokio::test]
async fn failed_draft_save_reports_error_on_close() {
    let (mut app, mut ui, dir) = test_app_and_ui();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    app.drafts_path_override = Some(file.join("drafts.json"));
    dispatch(Action::OpenComment, &mut app, &mut ui);
    dispatch(Action::Paste("keep".into()), &mut app, &mut ui);
    dispatch(Action::CloseOverlay, &mut app, &mut ui);
    assert!(ui
        .toasts
        .current()
        .unwrap()
        .message
        .contains("Failed to save draft"));
}
