use crate::{
    models::{ListPage, PageDetail, PageSummary, SpaceSummary},
    storage::Storage,
};

fn sample_page(id: &str, parent_id: Option<&str>, title: &str, pos: i32) -> PageSummary {
    PageSummary {
        id: id.to_string(),
        space_id: "sp-1".into(),
        space_key: "ENG".into(),
        parent_id: parent_id.map(str::to_string),
        title: title.to_string(),
        status: "current".into(),
        version_number: 2,
        author_id: None,
        author_name: Some("Bob".into()),
        updated_at: "2026-11-15T11:00:00Z".into(),
        position: pos,
        has_children: Some(parent_id.is_none()),
        web_url: format!("https://acme.atlassian.net/wiki/spaces/ENG/pages/{id}"),
    }
}

#[test]
fn test_spaces_pinned_and_page_tree_and_korean_search() {
    let storage = Storage::open_in_memory().unwrap();
    let sp = SpaceSummary {
        id: "sp-1".into(),
        key: "ENG".into(),
        name: "Engineering".into(),
        space_type: "global".into(),
        homepage_id: Some("100".into()),
        description: Some("Docs".into()),
        web_url: "https://acme.atlassian.net/wiki/spaces/ENG".into(),
        pinned: false,
    };
    storage.upsert_spaces(std::slice::from_ref(&sp)).unwrap();
    storage.set_space_pinned("ENG", true).unwrap();
    storage.upsert_spaces(&[sp]).unwrap();
    assert!(storage.list_spaces().unwrap()[0].pinned);

    let root = sample_page("100", None, "아키텍처 가이드", 1);
    let child = sample_page("101", Some("100"), "인증 설계 문서", 2);
    storage
        .upsert_pages(&[root.clone(), child.clone()])
        .unwrap();

    let roots = storage.list_space_root_pages("ENG").unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].id, "100");
    let children = storage.list_child_pages("100").unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].id, "101");

    let detail = PageDetail {
        summary: child.clone(),
        ancestors: vec![],
        labels: vec!["security".into()],
        body_raw: String::new(),
        body_representation: "markdown".into(),
        body_markdown: "JWT 토큰 및 배포 체크리스트".into(),
        blocks: vec![],
        toc: vec![],
        attachments: vec![],
        comments: vec![],
        linked_issue_keys: vec![],
        incomplete: vec![],
    };
    storage.upsert_page_detail(&detail).unwrap();

    // Re-upsert page summary preserves detail_json & body_markdown
    let mut updated_child = child;
    updated_child.version_number = 3;
    storage.upsert_pages(&[updated_child]).unwrap();
    let reloaded = storage.get_page_detail("101").unwrap().unwrap();
    assert_eq!(reloaded.body_markdown, "JWT 토큰 및 배포 체크리스트");

    // 2-char Korean queries ("설계", "배포") & unified search
    assert_eq!(storage.search_pages("설계", 10).unwrap().len(), 1);
    assert_eq!(storage.search_pages("배포", 10).unwrap().len(), 1);
    assert_eq!(storage.search_unified("체크리스트", 10).unwrap().len(), 1);
    assert_eq!(storage.cache_counts().unwrap().pages, 2);

    storage.delete_page("101").unwrap();
    assert!(storage.search_pages("체크리스트", 10).unwrap().is_empty());
}

#[test]
fn test_monotonic_version_split_brain_subresource_preserve_and_prune() {
    let storage = Storage::open_in_memory().unwrap();
    let mut p1 = sample_page("2001", None, "Runbook v1", 1);
    p1.version_number = 1;
    p1.updated_at = "2026-11-15T10:00:00Z".into();

    let d1 = PageDetail {
        summary: p1.clone(),
        labels: vec!["runbook".into()],
        body_markdown: "Runbook body v1".into(),
        ..Default::default()
    };
    storage.upsert_page_detail_for_site("site-a", &d1).unwrap();
    assert!(!storage
        .is_page_detail_stale_for_site("site-a", "2001")
        .unwrap());

    // Newer v2 summary updates title/version and marks detail stale
    let mut p2 = p1.clone();
    p2.title = "Runbook v2".into();
    p2.version_number = 2;
    p2.updated_at = "2026-11-17T10:00:00Z".into();
    storage
        .upsert_pages_for_site("site-a", &[p2.clone()])
        .unwrap();

    assert!(storage
        .is_page_detail_stale_for_site("site-a", "2001")
        .unwrap());
    let reconciled = storage
        .get_page_detail_for_site("site-a", "2001")
        .unwrap()
        .unwrap();
    assert_eq!(reconciled.summary.title, "Runbook v2");
    assert_eq!(reconciled.summary.version_number, 2);

    // Stale v1 upsert must NOT regress v2
    storage.upsert_pages_for_site("site-a", &[p1]).unwrap();
    let list = storage
        .list_space_root_pages_for_site("site-a", "ENG")
        .unwrap();
    assert_eq!(list[0].version_number, 2);
    assert_eq!(list[0].title, "Runbook v2");

    // Subresource failure preserves cached labels
    let mut d2 = PageDetail {
        summary: p2.clone(),
        labels: vec![],
        body_markdown: "Runbook body v2".into(),
        ..Default::default()
    };
    storage
        .upsert_page_detail_for_site_merging("site-a", &mut d2, true, true, true)
        .unwrap();
    assert_eq!(d2.labels, vec!["runbook".to_string()]);
    assert!(!storage
        .is_page_detail_stale_for_site("site-a", "2001")
        .unwrap());

    // Pruning root pages on site-a removes 2001 while preserving site-b
    storage.upsert_pages_for_site("site-b", &[p2]).unwrap();
    let removed = storage
        .prune_space_root_pages_for_site("site-a", "ENG", &[])
        .unwrap();
    assert_eq!(removed, 1);
    assert!(storage
        .get_page_detail_for_site("site-a", "2001")
        .unwrap()
        .is_none());
    assert_eq!(
        storage
            .list_space_root_pages_for_site("site-b", "ENG")
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn test_site_scoped_page_tree_and_delete_isolation() {
    let storage = Storage::open_in_memory().unwrap();
    let acme_root = sample_page("100", None, "Acme Root", 1);
    let acme_child = sample_page("101", Some("100"), "Acme Child", 2);
    let corp_root = sample_page("100", None, "Corp Root", 1);
    let corp_child = sample_page("101", Some("100"), "Corp Child", 2);

    storage
        .upsert_pages_for_site("acme-cloud", &[acme_root, acme_child])
        .unwrap();
    storage
        .upsert_pages_for_site("corp-dc", &[corp_root, corp_child])
        .unwrap();

    assert_eq!(
        storage
            .list_space_root_pages_for_site("acme-cloud", "ENG")
            .unwrap()[0]
            .title,
        "Acme Root"
    );
    assert_eq!(
        storage.list_child_pages_for_site("corp-dc", "100").unwrap()[0].title,
        "Corp Child"
    );
    assert_eq!(
        storage
            .list_pages_for_site("acme-cloud", Some("ENG"), 10)
            .unwrap()
            .len(),
        2
    );

    // Delete page 101 only on acme-cloud
    storage.delete_page_for_site("acme-cloud", "101").unwrap();
    assert!(storage
        .list_child_pages_for_site("acme-cloud", "100")
        .unwrap()
        .is_empty());
    assert_eq!(
        storage
            .list_child_pages_for_site("corp-dc", "100")
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn regression_atlassian_bug_02_storage_hierarchy_enrichment_separate_from_version_guard() {
    let storage = Storage::open_in_memory().unwrap();
    // v3 detail cached without parent_id yet
    let mut p_v3 = sample_page("301", None, "V3 Page", 1);
    p_v3.version_number = 3;
    p_v3.updated_at = "2026-11-18T12:00:00Z".into();
    let d_v3 = PageDetail {
        summary: p_v3.clone(),
        body_markdown: "Authoritative v3 body".into(),
        ..Default::default()
    };
    storage.upsert_page_detail_for_site("cloud", &d_v3).unwrap();

    // Live child listing without version/space_key enriches parent_id without downgrading v3 body/version
    let child_listing = PageSummary {
        id: "301".into(),
        space_id: "5001".into(),
        space_key: String::new(),
        parent_id: Some("100".into()),
        title: "Stale Child Title".into(),
        status: "current".into(),
        version_number: 0,
        author_id: None,
        author_name: None,
        updated_at: String::new(),
        position: 2,
        has_children: None,
        web_url: String::new(),
    };
    storage
        .upsert_pages_for_site("cloud", &[child_listing])
        .unwrap();
    let detail = storage
        .get_page_detail_for_site("cloud", "301")
        .unwrap()
        .unwrap();
    assert_eq!(detail.summary.version_number, 3);
    assert_eq!(detail.summary.title, "V3 Page");
    assert_eq!(detail.summary.parent_id.as_deref(), Some("100"));
    assert_eq!(detail.summary.space_key, "ENG");
    assert_eq!(detail.body_markdown, "Authoritative v3 body");
    assert!(!storage
        .is_page_detail_stale_for_site("cloud", "301")
        .unwrap());

    // CQL search with missing parent_id and empty space_id preserves parent_id="100" and space_id="sp-1"
    let search_hit = PageSummary {
        id: "301".into(),
        space_id: String::new(),
        space_key: "ENG".into(),
        parent_id: None,
        title: "V3 Page".into(),
        status: "current".into(),
        version_number: 3,
        author_id: None,
        author_name: None,
        updated_at: "2026-11-18T12:00:00Z".into(),
        position: 0,
        has_children: None,
        web_url: String::new(),
    };
    storage
        .upsert_pages_for_site("cloud", &[search_hit])
        .unwrap();
    let detail_after_search = storage
        .get_page_detail_for_site("cloud", "301")
        .unwrap()
        .unwrap();
    assert_eq!(
        detail_after_search.summary.parent_id.as_deref(),
        Some("100")
    );
    assert_eq!(detail_after_search.summary.space_id, "sp-1");

    // Authoritative root listing clears parent_id when page is moved to root
    let moved_root = PageSummary {
        parent_id: None,
        ..detail_after_search.summary.clone()
    };
    storage
        .upsert_authoritative_pages_for_site("cloud", &[moved_root])
        .unwrap();
    let detail_root = storage
        .get_page_detail_for_site("cloud", "301")
        .unwrap()
        .unwrap();
    assert_eq!(detail_root.summary.parent_id, None);
}

#[test]
fn has_children_is_unknown_then_true_then_false() {
    let storage = Storage::open_in_memory().unwrap();
    let make = |id: &str, parent_id: Option<&str>| PageSummary {
        id: id.into(),
        space_id: "sp-1".into(),
        space_key: "ENG".into(),
        parent_id: parent_id.map(str::to_string),
        title: format!("Page {id}"),
        status: "current".into(),
        version_number: 1,
        updated_at: "2026-11-20T00:00:00Z".into(),
        has_children: None,
        ..Default::default()
    };

    // (a) Upsert 700 with None -> reads as None
    storage
        .upsert_pages_for_site("default", &[make("700", None)])
        .unwrap();
    let roots = storage
        .list_space_root_pages_for_site("default", "ENG")
        .unwrap();
    assert_eq!(roots[0].has_children, None);

    // (b) Upsert child 701 with parent 700 -> 700 becomes Some(true)
    storage
        .upsert_pages_for_site("default", &[make("701", Some("700"))])
        .unwrap();
    let roots = storage
        .list_space_root_pages_for_site("default", "ENG")
        .unwrap();
    assert_eq!(roots[0].has_children, Some(true));

    // (c) Record empty, complete first child page for 701 -> 701 becomes Some(false)
    let empty_complete = ListPage {
        items: Vec::new(),
        has_more: Some(false),
        next_cursor: None,
    };
    storage
        .record_child_pages_page_for_site("default", "701", &empty_complete, true)
        .unwrap();
    let kids = storage.list_child_pages_for_site("default", "700").unwrap();
    assert_eq!(kids[0].id, "701");
    assert_eq!(kids[0].has_children, Some(false));

    // (d) Empty page with has_more: None for 702 -> stays None
    storage
        .upsert_pages_for_site("default", &[make("702", None)])
        .unwrap();
    let empty_unknown = ListPage {
        items: Vec::new(),
        has_more: None,
        next_cursor: None,
    };
    storage
        .record_child_pages_page_for_site("default", "702", &empty_unknown, true)
        .unwrap();
    let roots = storage
        .list_space_root_pages_for_site("default", "ENG")
        .unwrap();
    let p702 = roots.iter().find(|p| p.id == "702").unwrap();
    assert_eq!(p702.has_children, None);

    // (e) Legacy row with has_children = 0 reads as None
    {
        let conn = storage.lock_conn().unwrap();
        conn.execute(
            "INSERT INTO pages (site_id, id, space_id, space_key, parent_id, title, status, version_number, updated_at, position, has_children, web_url) VALUES ('default', '703', 'sp-1', 'ENG', NULL, 'Legacy', 'current', 1, '2026-11-20T00:00:00Z', 0, 0, '')",
            [],
        )
        .unwrap();
    }
    let roots = storage
        .list_space_root_pages_for_site("default", "ENG")
        .unwrap();
    let p703 = roots.iter().find(|p| p.id == "703").unwrap();
    assert_eq!(p703.has_children, None);
}

#[test]
fn record_pages_prune_only_on_complete_first_page() {
    let storage = Storage::open_in_memory().unwrap();
    let a = sample_page("A", Some("P"), "Child A", 1);
    let b = sample_page("B", Some("P"), "Child B", 2);
    storage
        .upsert_pages_for_site("default", &[a.clone(), b.clone()])
        .unwrap();

    // (a) has_more = Some(true), first_page = true -> B kept
    storage
        .record_child_pages_page_for_site(
            "default",
            "P",
            &ListPage {
                items: vec![a.clone()],
                has_more: Some(true),
                next_cursor: Some("1".into()),
            },
            true,
        )
        .unwrap();
    assert_eq!(
        storage
            .list_child_pages_for_site("default", "P")
            .unwrap()
            .len(),
        2
    );

    // (b) has_more = Some(false), first_page = false -> B kept
    storage
        .record_child_pages_page_for_site(
            "default",
            "P",
            &ListPage {
                items: vec![a.clone()],
                has_more: Some(false),
                next_cursor: None,
            },
            false,
        )
        .unwrap();
    assert_eq!(
        storage
            .list_child_pages_for_site("default", "P")
            .unwrap()
            .len(),
        2
    );

    // (c) has_more = Some(false), first_page = true -> B pruned
    storage
        .record_child_pages_page_for_site(
            "default",
            "P",
            &ListPage {
                items: vec![a],
                has_more: Some(false),
                next_cursor: None,
            },
            true,
        )
        .unwrap();
    let remaining = storage.list_child_pages_for_site("default", "P").unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, "A");
}

fn cached_page_ids(storage: &Storage, site_id: &str) -> Vec<String> {
    let conn = storage.lock_conn().unwrap();
    let mut stmt = conn
        .prepare("SELECT id FROM pages WHERE site_id = ?1 ORDER BY id")
        .unwrap();
    let rows = stmt
        .query_map([site_id], |r| r.get::<_, String>(0))
        .unwrap();
    rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
}

fn cached_page_fts_ids(storage: &Storage, site_id: &str) -> Vec<String> {
    let conn = storage.lock_conn().unwrap();
    let mut stmt = conn
        .prepare("SELECT page_id FROM pages_fts WHERE site_id = ?1 ORDER BY page_id")
        .unwrap();
    let rows = stmt
        .query_map([site_id], |r| r.get::<_, String>(0))
        .unwrap();
    rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
}

#[test]
fn prune_root_pages_matches_space_key_case_insensitively() {
    let storage = Storage::open_in_memory().unwrap();
    storage
        .upsert_pages_for_site(
            "default",
            &[
                sample_page("R1", None, "Root one", 1),
                sample_page("R2", None, "Root two", 2),
            ],
        )
        .unwrap();

    // Cached rows carry "ENG"; the caller spells the same space "eng".
    let removed = storage
        .prune_space_root_pages_for_site("default", "eng", &["R1".to_string()])
        .unwrap();
    assert_eq!(removed, 1);
    assert_eq!(cached_page_ids(&storage, "default"), vec!["R1".to_string()]);
}

#[test]
fn prune_root_page_removes_cached_descendants() {
    let storage = Storage::open_in_memory().unwrap();
    let tree = [
        sample_page("KEEP", None, "Kept root", 1),
        sample_page("K1", Some("KEEP"), "Child of kept root", 1),
        sample_page("GONE", None, "Removed root", 2),
        sample_page("C1", Some("GONE"), "Child of removed root", 1),
        sample_page("G1", Some("C1"), "Grandchild of removed root", 1),
    ];
    storage.upsert_pages_for_site("default", &tree).unwrap();
    storage.upsert_pages_for_site("site-b", &tree).unwrap();
    assert_eq!(cached_page_fts_ids(&storage, "default").len(), 5);

    let removed = storage
        .prune_space_root_pages_for_site("default", "ENG", &["KEEP".to_string()])
        .unwrap();

    // The root and everything cached below it are gone, from the table and from FTS.
    let expected = vec!["K1".to_string(), "KEEP".to_string()];
    assert_eq!(cached_page_ids(&storage, "default"), expected);
    assert_eq!(cached_page_fts_ids(&storage, "default"), expected);
    assert_eq!(removed, 3);
    assert!(storage
        .list_child_pages_for_site("default", "GONE")
        .unwrap()
        .is_empty());
    // Same ids on another site are untouched.
    assert_eq!(cached_page_ids(&storage, "site-b").len(), 5);
    assert_eq!(cached_page_fts_ids(&storage, "site-b").len(), 5);
}

#[test]
fn prune_child_page_removes_cached_descendants() {
    let storage = Storage::open_in_memory().unwrap();
    storage
        .upsert_pages_for_site(
            "default",
            &[
                sample_page("P", None, "Parent", 1),
                sample_page("A", Some("P"), "Kept child", 1),
                sample_page("A1", Some("A"), "Child of kept child", 1),
                sample_page("B", Some("P"), "Removed child", 2),
                sample_page("B1", Some("B"), "Grandchild", 1),
                sample_page("B2", Some("B1"), "Great-grandchild", 1),
            ],
        )
        .unwrap();

    let removed = storage
        .prune_child_pages_for_site("default", "P", &["A".to_string()])
        .unwrap();

    let expected = vec!["A".to_string(), "A1".to_string(), "P".to_string()];
    assert_eq!(cached_page_ids(&storage, "default"), expected);
    assert_eq!(cached_page_fts_ids(&storage, "default"), expected);
    assert_eq!(removed, 3);
}
