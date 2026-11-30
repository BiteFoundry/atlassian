use super::nav::draw_space_and_tree;
use super::reader::{build_wiki_reader_doc, draw_wiki_reader};
use super::*;
use crate::{
    atlassian::AtlassianClient,
    auth::AuthManager,
    config::{AppConfig, DeploymentKind, Persona, SiteProfile},
    models::{PageDetail, SiteScope, SpaceSummary},
    storage::Storage,
    sync,
    ui::{app::PaneFocus, hitmap::HitTarget},
};
use ratatui::{backend::TestBackend, Terminal};
use tokio::sync::mpsc;

fn app_and_ui(cfg: AppConfig) -> (AppState, UiState) {
    let auth = AuthManager::new("test");
    let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let (core_tx, _) = mpsc::unbounded_channel();
    let sync_ctrl = sync::spawn_sync_engine(cfg.clone(), client.clone(), storage.clone(), core_tx);
    let (ui_tx, _) = mpsc::unbounded_channel();
    let app = AppState::new_with_persona(
        cfg.clone(),
        Persona::Confluence,
        auth,
        client,
        storage,
        sync_ctrl,
        ui_tx,
    );
    let mut ui = UiState::from_config_with_persona(&cfg, Persona::Confluence);
    ui.focus = PaneFocus::Nav;
    (app, ui)
}

fn single_site() -> (AppState, UiState) {
    app_and_ui(AppConfig {
        site_url: "https://acme.atlassian.net".into(),
        ..Default::default()
    })
}

fn space(key: &str, name: &str) -> SpaceSummary {
    SpaceSummary {
        id: format!("id-{key}"),
        key: key.into(),
        name: name.into(),
        space_type: "global".into(),
        ..Default::default()
    }
}

fn numbered_space(i: usize) -> SpaceSummary {
    space(&format!("S{i:03}"), &format!("Space {i:03}"))
}

/// Draws the Confluence nav pane into a `width` x `height` buffer; returns its rows.
fn render_nav(app: &AppState, ui: &mut UiState, width: u16, height: u16) -> Vec<String> {
    ui.hitmap.clear();
    ui.site_group_keys.clear();
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| draw_space_and_tree(f, Rect::new(0, 0, width, height), app, ui))
        .unwrap();
    let buf = terminal.backend().buffer();
    (0..height)
        .map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect())
        .collect()
}

fn row_of(rows: &[String], text: &str) -> Option<u16> {
    rows.iter().position(|r| r.contains(text)).map(|y| y as u16)
}

#[tokio::test]
async fn spaces_pane_scrolls_to_selected_row_beyond_height() {
    let (mut app, mut ui) = single_site();
    app.spaces = (0..300).map(numbered_space).collect();
    ui.confluence_ui.selected_space = 250;

    let rows = render_nav(&app, &mut ui, 40, 20);
    let y = row_of(&rows, "Space 250 (S250)").expect("selected space 250 is on screen");
    assert!(
        rows[y as usize].contains("▸ Space 250"),
        "row is marked selected"
    );
    assert_eq!(ui.hitmap.hit(y, 4), Some(HitTarget::SpaceItem(250)));
    assert!(
        row_of(&rows, "Space 000").is_none(),
        "top of the list scrolled away"
    );
    assert!(
        row_of(&rows, "SPACES ▲▼ 251/300").is_some(),
        "clipped title shows position:\n{}",
        rows.join("\n")
    );

    // Back to the top: the window follows the selection up again.
    ui.confluence_ui.selected_space = 0;
    let rows = render_nav(&app, &mut ui, 40, 20);
    let y = row_of(&rows, "Space 000 (S000)").expect("space 0 is on screen");
    assert_eq!(ui.hitmap.hit(y, 4), Some(HitTarget::SpaceItem(0)));
    assert!(row_of(&rows, "Space 250").is_none());
    assert!(
        row_of(&rows, "SPACES ▼ 1/300").is_some(),
        "{}",
        rows.join("\n")
    );
}

#[tokio::test]
async fn spaces_pane_filter_narrows_rows_and_keeps_real_indices() {
    let (mut app, mut ui) = single_site();
    app.spaces = vec![
        space("ENG", "Engineering"),
        space("OPS", "Operations"),
        space("~jdoe", "John Doe"),
        space("DOCS", "Engineering Docs"),
        space("ENGX", "Experiments"),
    ];
    ui.confluence_ui.space_filter.set_text("eng");
    ui.confluence_ui.space_filter_active = true;
    ui.confluence_ui.selected_space = 3;

    // Ranked: exact key, key prefix, then name word prefix; indices stay real.
    assert_eq!(app.visible_space_indices(&ui), vec![0, 4, 3]);

    let rows = render_nav(&app, &mut ui, 40, 24);
    assert!(
        row_of(&rows, "/ eng▏  3/5").is_some(),
        "filter row:\n{}",
        rows.join("\n")
    );
    let eng = row_of(&rows, "Engineering (ENG)").unwrap();
    let engx = row_of(&rows, "Experiments (ENGX)").unwrap();
    let docs = row_of(&rows, "Engineering Docs (DOCS)").unwrap();
    assert!(eng < engx && engx < docs, "rows follow the ranking");
    assert_eq!(ui.hitmap.hit(eng, 4), Some(HitTarget::SpaceItem(0)));
    assert_eq!(ui.hitmap.hit(engx, 4), Some(HitTarget::SpaceItem(4)));
    assert_eq!(ui.hitmap.hit(docs, 4), Some(HitTarget::SpaceItem(3)));
    assert!(
        rows[docs as usize].contains("▸ Engineering Docs"),
        "selection kept"
    );
    assert!(row_of(&rows, "Operations").is_none());
    assert!(row_of(&rows, "John Doe").is_none());

    // `~` keeps personal spaces only.
    ui.confluence_ui.space_filter.set_text("~");
    assert_eq!(app.visible_space_indices(&ui), vec![2]);
    let rows = render_nav(&app, &mut ui, 40, 24);
    let jdoe = row_of(&rows, "John Doe (~jdoe)").unwrap();
    assert_eq!(ui.hitmap.hit(jdoe, 4), Some(HitTarget::SpaceItem(2)));
}

#[tokio::test]
async fn spaces_pane_multi_site_scrolls_with_group_headers() {
    let site = |id: &str, name: &str| SiteProfile {
        id: id.into(),
        name: name.into(),
        site_url: format!("https://{id}.example.com"),
        deployment: DeploymentKind::Cloud,
        account_id: "default".into(),
        enabled: true,
        ..Default::default()
    };
    let (mut app, mut ui) = app_and_ui(AppConfig {
        sites: vec![site("site-a", "Alpha"), site("site-b", "Beta")],
        default_site: Some("site-a".into()),
        ..Default::default()
    });
    app.site_scope = SiteScope::All;
    app.spaces = (0..80).map(numbered_space).collect();
    app.space_site_ids = (0..80)
        .map(|i| if i < 40 { "site-a" } else { "site-b" }.to_string())
        .collect();
    assert!(app.is_multi_site_all_mode());

    // Deep in the second group: Beta's space 75 scrolls into view.
    ui.confluence_ui.selected_space = 75;
    let rows = render_nav(&app, &mut ui, 40, 20);
    let y = row_of(&rows, "Space 075 (S075)").expect("space 75 is on screen");
    assert_eq!(ui.hitmap.hit(y, 4), Some(HitTarget::SpaceItem(75)));
    assert!(
        row_of(&rows, "Alpha (40)").is_none(),
        "first group header scrolled away"
    );
    assert!(row_of(&rows, "76/80").is_some(), "{}", rows.join("\n"));

    // First space of the second group: its header row is on screen and clickable.
    ui.confluence_ui.selected_space = 40;
    let rows = render_nav(&app, &mut ui, 40, 20);
    let header = row_of(&rows, "▾ Beta (40)").expect("Beta header on screen");
    let first = row_of(&rows, "Space 040 (S040)").unwrap();
    assert_eq!(first, header + 1);
    assert_eq!(ui.hitmap.hit(first, 4), Some(HitTarget::SpaceItem(40)));
    match ui.hitmap.hit(header, 4) {
        Some(HitTarget::SiteGroupHeader(idx)) => {
            assert_eq!(ui.site_group_keys[idx], "wiki:site-b")
        }
        other => panic!("expected Beta group header, got {other:?}"),
    }

    // Navigation order is the display order: collapsing Alpha hides its spaces.
    ui.collapsed_site_groups.insert("wiki:site-a".into());
    let visible = app.visible_space_indices(&ui);
    assert_eq!(visible.first(), Some(&40));
    assert_eq!(visible.len(), 40);
}

#[tokio::test]
async fn page_tree_draws_chevron_for_unknown_children_and_dot_for_confirmed_leaf() {
    use crate::{models::PageSummary, ui::app::SiteKey};

    let (mut app, mut ui) = single_site();
    app.spaces = vec![space("ENG", "Engineering")];
    let site = app.tree_site(&ui);
    app.root_pages_by_space.insert(
        SiteKey::new(&site, "ENG"),
        vec![
            PageSummary {
                id: "home".into(),
                space_key: "ENG".into(),
                title: "Space Home".into(),
                has_children: None,
                ..Default::default()
            },
            PageSummary {
                id: "leaf".into(),
                space_key: "ENG".into(),
                title: "Leaf Page".into(),
                has_children: Some(false),
                ..Default::default()
            },
        ],
    );

    let rows = render_nav(&app, &mut ui, 40, 20);
    let home_y = row_of(&rows, "Space Home").expect("home row drawn");
    let leaf_y = row_of(&rows, "Leaf Page").expect("leaf row drawn");
    let home_row = &rows[home_y as usize];
    let leaf_row = &rows[leaf_y as usize];
    assert!(home_row.contains("▸ Space Home"), "{home_row}");
    assert!(leaf_row.contains("· Leaf Page"), "{leaf_row}");

    let chev_x = home_row.chars().position(|c| c == '▸').unwrap() as u16;
    assert_eq!(
        ui.hitmap.hit(home_y, chev_x),
        Some(HitTarget::TreeChevron(0))
    );
    let dot_x = leaf_row.chars().position(|c| c == '·').unwrap() as u16;
    assert_eq!(ui.hitmap.hit(leaf_y, dot_x), Some(HitTarget::TreeRow(1)));
}

#[tokio::test]
async fn space_filter_windows_100_char_query_and_wiki_reader_wraps_title_meta_and_empty_state() {
    use crate::models::PageSummary;

    let (mut app, mut ui) = single_site();
    app.spaces = vec![
        space("ENG", "Engineering"),
        space("OPS", "Operations"),
        space("DOCS", "Documentation"),
    ];
    let long_query = format!("{}TAIL_SPACE_99", "space_query_".repeat(8));
    assert!(long_query.len() >= 100);
    ui.confluence_ui.space_filter.set_text(long_query);
    ui.confluence_ui.space_filter_active = true;

    let rows = render_nav(&app, &mut ui, 40, 20);
    let filter_row = rows
        .iter()
        .find(|r| r.contains(" / "))
        .expect("filter row rendered");
    assert!(
        filter_row.contains("TAIL_SPACE_99"),
        "expected tail of 100-char space filter query:\n{filter_row}"
    );
    assert!(
        filter_row.contains('▏'),
        "expected cursor `▏` in space filter row:\n{filter_row}"
    );
    assert!(
        filter_row.contains("0/3"),
        "expected match count in space filter row:\n{filter_row}"
    );

    // Wiki page title and metadata wrap cleanly without truncation at narrow width.
    let page = PageDetail {
        summary: PageSummary {
            id: "p1".into(),
            space_key: "ENG".into(),
            title: "매우 긴 한글 컨플루언스 문서 제목이 좁은 화면에서도 잘리지 않고 줄바꿈됩니다"
                .into(),
            version_number: 7,
            author_name: Some("Hong Gildong".into()),
            updated_at: "2026-11-25T09:00:00Z".into(),
            ..Default::default()
        },
        labels: vec![
            "architecture".into(),
            "track-d".into(),
            "lossless-wrap".into(),
        ],
        ..Default::default()
    };
    let lines = build_wiki_reader_doc(&page, 32, &app, &ui).to_vec();
    let compact: String = lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<String>()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(compact.contains("매우긴한글컨플루언스문서제목이좁은화면에서도잘리지않고줄바꿈됩니다"));
    assert!(compact.contains("v7·HongGildong·2026-11-25T09:00:00Z"));
    assert!(compact.contains("#architecture#track-d#lossless-wrap"));
    // Title & metadata lines (indices 1..action_row) must fit width <= 32.
    for line in lines.iter().take(4) {
        assert!(
            line.width() <= 32,
            "wiki header line exceeded 32 cols (width={}): {:?}",
            line.width(),
            line
        );
    }

    // Empty-state prompt wraps cleanly in a narrow reader pane.
    app.active_page = None;
    let mut terminal = Terminal::new(TestBackend::new(32, 10)).unwrap();
    terminal
        .draw(|f| draw_wiki_reader(f, Rect::new(0, 0, 32, 10), &app, &mut ui))
        .unwrap();
    let buf = terminal.backend().buffer();
    let full_text: String = (0..10)
        .map(|y| (0..32).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        full_text.contains("new page."),
        "expected wrapped empty-state prompt tail:\n{full_text}"
    );
}

#[tokio::test]
async fn incremental_wiki_cache_reuses_sections_on_scroll_hover_and_comment_append() {
    use crate::models::{ConfluenceComment, PageSummary};
    use crate::ui::doc_view::{
        reset_section_render_cache_for_tests, section_render_misses_for_tests,
    };

    reset_section_render_cache_for_tests();
    let (mut app, mut ui) = single_site();

    let make_comment = |id: &str, body: &str| ConfluenceComment {
        id: id.into(),
        page_id: "page-7".into(),
        author_name: "Bob".into(),
        body_markdown: body.into(),
        created_at: "2026-11-30T10:00:00Z".into(),
        ..Default::default()
    };

    let page_v1 = PageDetail {
        summary: PageSummary {
            id: "page-7".into(),
            space_key: "ENG".into(),
            title: "Architecture Runbook".into(),
            version_number: 3,
            author_name: Some("Alice".into()),
            updated_at: "2026-11-30T10:00:00Z".into(),
            ..Default::default()
        },
        body_markdown: "## Overview\n\nWiki page body paragraph for incremental cache test.".into(),
        comments: vec![make_comment("wc1", "Initial wiki comment.")],
        ..Default::default()
    };
    app.active_page = Some(page_v1.clone());

    let area = Rect::new(0, 0, 80, 14);
    let mut terminal = Terminal::new(TestBackend::new(80, 14)).unwrap();

    // Initial draw: 1 body + 1 comment = 2 section renders.
    terminal
        .draw(|f| draw_wiki_reader(f, area, &app, &mut ui))
        .unwrap();
    assert_eq!(section_render_misses_for_tests(), 2);
    assert_eq!(ui.wiki_render_cache.len(), 1);

    // Scrolling and hover hit DocRenderCache with zero additional section renders.
    ui.confluence_ui.reader_scroll = 3;
    let _ = ui.hover.set_coords(15, 4);
    terminal
        .draw(|f| draw_wiki_reader(f, area, &app, &mut ui))
        .unwrap();
    assert_eq!(section_render_misses_for_tests(), 2);

    // Appending 1 comment renders ONLY the new comment (body + wc1 hit SectionRenderCache).
    app.active_page
        .as_mut()
        .unwrap()
        .comments
        .push(make_comment("wc2", "Second wiki comment."));
    terminal
        .draw(|f| draw_wiki_reader(f, area, &app, &mut ui))
        .unwrap();
    assert_eq!(section_render_misses_for_tests(), 3);
    assert_eq!(ui.wiki_render_cache.len(), 2);

    // Switching back to previous page hits bounded DocRenderCache with zero misses.
    app.active_page = Some(page_v1);
    terminal
        .draw(|f| draw_wiki_reader(f, area, &app, &mut ui))
        .unwrap();
    assert_eq!(section_render_misses_for_tests(), 3);
}
