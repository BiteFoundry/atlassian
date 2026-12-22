use rusqlite::{params, Connection, OptionalExtension};

use crate::{
    models::{
        BoardSummary, IssueComment, IssueDetail, IssueStatus, IssueSummary, IssueType, ListPage,
        ProjectSummary, SprintSummary, StatusCategory, UserSummary,
    },
    storage::{db::DEFAULT_SITE_ID, Storage},
};

use super::*;

#[test]
fn single_site_my_work_excludes_done_and_other_assignees() {
    let storage = Storage::open_in_memory().unwrap();
    let user = |id: &str| UserSummary {
        id: id.into(),
        display_name: id.to_uppercase(),
        ..Default::default()
    };
    let with = |key: &str, assignee: Option<&str>, done: bool| {
        let mut it = sample_issue(key, "ATL", key, None);
        it.assignee = assignee.map(user);
        it.updated_at = format!("2026-11-2{}T00:00:00Z", key.len() % 10);
        if done {
            it.status = IssueStatus {
                id: "3".into(),
                name: "Done".into(),
                category: StatusCategory::Done,
            };
        }
        it
    };
    storage
        .upsert_issues_for_site(
            "site-a",
            &[
                with("ATL-1", Some("me-a"), false),
                with("ATL-2", Some("someone"), false),
                with("ATL-3", Some("me-a"), true),
                with("ATL-4", None, false),
            ],
        )
        .unwrap();
    storage
        .upsert_issues_for_site("site-b", &[with("ATL-9", Some("me-a"), false)])
        .unwrap();

    let mine: Vec<String> = storage
        .list_my_work_for_site("site-a", Some("me-a"), 40)
        .unwrap()
        .into_iter()
        .map(|i| i.key)
        .collect();
    assert_eq!(mine, vec!["ATL-1".to_string()]);

    // Without a known identity: open issues of this site only.
    let mut open: Vec<String> = storage
        .list_my_work_for_site("site-a", None, 40)
        .unwrap()
        .into_iter()
        .map(|i| i.key)
        .collect();
    open.sort();
    assert_eq!(open, vec!["ATL-1", "ATL-2", "ATL-4"]);

    // The all-sites listing keeps its previous shape.
    assert_eq!(storage.list_my_work_all_sites(40).unwrap().len(), 4);
}

fn sample_issue(
    key: &str,
    project_key: &str,
    summary: &str,
    sprint_id: Option<i64>,
) -> IssueSummary {
    IssueSummary {
        id: format!("id-{key}"),
        key: key.to_string(),
        project_key: project_key.to_string(),
        summary: summary.to_string(),
        status: IssueStatus {
            id: "1".into(),
            name: "In Progress".into(),
            category: StatusCategory::InProgress,
        },
        priority: None,
        issue_type: IssueType {
            id: "10".into(),
            name: "Task".into(),
            subtask: false,
            epic: false,
        },
        assignee: None,
        reporter: None,
        parent_key: None,
        parent_summary: None,
        labels: vec!["backend".into(), "인증".into()],
        story_points: Some(3.0),
        sprint_id,
        sprint_name: sprint_id.map(|s| format!("Sprint {s}")),
        comment_count: 1,
        attachment_count: 0,
        created_at: "2026-11-01T00:00:00Z".into(),
        updated_at: "2026-11-15T10:00:00Z".into(),
        web_url: format!("https://acme.atlassian.net/browse/{key}"),
    }
}

#[test]
fn test_projects_pinned_preserved_and_builtin_filters() {
    let storage = Storage::open_in_memory().unwrap();
    let filters = storage.list_saved_filters().unwrap();
    assert_eq!(filters.len(), 4);
    assert!(filters
        .iter()
        .any(|f| f.id == "my_open" && f.name == "Assigned to me (open)"));

    let p = ProjectSummary {
        id: "100".into(),
        key: "PROJ".into(),
        name: "Core Platform".into(),
        project_type: "software".into(),
        lead_name: Some("Alice".into()),
        avatar_url: None,
        pinned: false,
    };
    storage.upsert_projects(std::slice::from_ref(&p)).unwrap();
    storage.set_project_pinned("PROJ", true).unwrap();
    // Re-upsert with pinned: false should preserve pinned = true
    storage.upsert_projects(&[p]).unwrap();
    let list = storage.list_projects().unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].pinned);
}

#[test]
fn test_issue_detail_preserved_on_summary_upsert_and_korean_2char_search() {
    let storage = Storage::open_in_memory().unwrap();
    let summary = sample_issue("PROJ-1", "PROJ", "OAuth2 로그인 개선", Some(42));
    storage
        .upsert_issues(std::slice::from_ref(&summary))
        .unwrap();

    let detail = IssueDetail {
        summary: summary.clone(),
        description_raw: String::new(),
        description_markdown: "무중단 배포 파이프라인 및 장애 복구 절차 정리".into(),
        description_blocks: Vec::new(),
        fix_versions: vec!["v1.0".into()],
        components: vec![],
        subtasks: vec![],
        linked_issues: vec![],
        linked_pages: vec![],
        attachments: vec![],
        comments: vec![],
        incomplete: vec![],
        custom_fields: Default::default(),
    };
    storage.upsert_issue_detail(&detail).unwrap();

    // List-level upsert updates summary without erasing cached detail_json / description_markdown
    let mut updated_summary = summary.clone();
    updated_summary.summary = "OAuth2 로그인 성능 개선".into();
    storage.upsert_issues(&[updated_summary]).unwrap();

    let loaded_detail = storage.get_issue_detail("PROJ-1").unwrap().unwrap();
    assert_eq!(
        loaded_detail.description_markdown,
        "무중단 배포 파이프라인 및 장애 복구 절차 정리"
    );

    // 2-char Korean query ("배포", "장애", "인증") must match
    let hits_deploy = storage.search_issues("배포", 10).unwrap();
    assert_eq!(hits_deploy.len(), 1);
    assert_eq!(hits_deploy[0].id_or_key, "PROJ-1");

    let hits_incident = storage.search_issues("장애", 10).unwrap();
    assert_eq!(hits_incident.len(), 1);

    // Exact key search
    let hits_key = storage.search_issues("PROJ-1", 10).unwrap();
    assert_eq!(hits_key.len(), 1);

    // >=3 char FTS5 trigram search
    let hits_trigram = storage.search_issues("파이프라인", 10).unwrap();
    assert_eq!(hits_trigram.len(), 1);

    // Delete removes from both table and FTS5
    storage.delete_issue("PROJ-1").unwrap();
    assert!(storage.search_issues("파이프라인", 10).unwrap().is_empty());
    assert!(storage.get_issue_detail("PROJ-1").unwrap().is_none());
}

#[test]
fn test_board_sprint_issue_listing() {
    let storage = Storage::open_in_memory().unwrap();
    storage
        .upsert_boards(&[BoardSummary {
            id: 7,
            name: "Platform Scrum".into(),
            board_type: "scrum".into(),
            project_key: Some("PLAT".into()),
            project_name: Some("Platform".into()),
            columns_fallback: false,
            columns: vec![],
        }])
        .unwrap();
    storage
        .upsert_sprints(&[SprintSummary {
            id: 77,
            board_id: 7,
            origin_board_id: None,
            name: "Sprint 77".into(),
            state: "active".into(),
            start_date: None,
            end_date: None,
            goal: None,
        }])
        .unwrap();
    let i1 = sample_issue("PLAT-10", "PLAT", "Active sprint work", Some(77));
    let i2 = sample_issue("PLAT-11", "PLAT", "Backlog work", None);
    storage.upsert_board_issues(7, None, &[i1, i2]).unwrap();

    assert_eq!(storage.list_board_issues(7, None, 50).unwrap().len(), 2);
    let sprint_only = storage.list_board_issues(7, Some(77), 50).unwrap();
    assert_eq!(sprint_only.len(), 1);
    assert_eq!(sprint_only[0].key, "PLAT-10");
}

#[test]
fn test_site_scoped_board_issues_do_not_leak_across_sites() {
    let storage = Storage::open_in_memory().unwrap();
    for (site, summary) in [("acme-cloud", "Acme issue"), ("corp-dc", "Corp issue")] {
        storage
            .upsert_boards_for_site(
                site,
                &[BoardSummary {
                    id: 1,
                    name: format!("{site} Board"),
                    board_type: "scrum".into(),
                    project_key: Some("ENG".into()),
                    project_name: Some("Engineering".into()),
                    columns_fallback: false,
                    columns: vec![],
                }],
            )
            .unwrap();
        storage
            .upsert_sprints_for_site(
                site,
                &[SprintSummary {
                    id: 10,
                    board_id: 1,
                    origin_board_id: None,
                    name: format!("{site} Sprint"),
                    state: "active".into(),
                    start_date: None,
                    end_date: None,
                    goal: None,
                }],
            )
            .unwrap();
        storage
            .upsert_board_issues_for_site(
                site,
                1,
                Some(10),
                &[sample_issue("ENG-1", "ENG", summary, Some(10))],
            )
            .unwrap();
    }

    let acme = storage
        .list_board_issues_for_site("acme-cloud", 1, Some(10), 20)
        .unwrap();
    let corp = storage
        .list_board_issues_for_site("corp-dc", 1, Some(10), 20)
        .unwrap();
    assert_eq!(acme.len(), 1);
    assert_eq!(acme[0].summary, "Acme issue");
    assert_eq!(corp.len(), 1);
    assert_eq!(corp[0].summary, "Corp issue");

    // Deleting ENG-1 on acme-cloud must leave corp-dc ENG-1 intact
    storage
        .delete_issue_for_site("acme-cloud", "ENG-1")
        .unwrap();
    assert!(storage
        .list_board_issues_for_site("acme-cloud", 1, Some(10), 20)
        .unwrap()
        .is_empty());
    assert_eq!(
        storage
            .list_board_issues_for_site("corp-dc", 1, Some(10), 20)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn test_monotonic_updated_at_split_brain_remotelink_preserve_and_board_prune() {
    use crate::models::LinkedConfluencePage;

    let storage = Storage::open_in_memory().unwrap();
    let mut v1 = sample_issue("PROJ-10", "PROJ", "v1 summary", Some(10));
    v1.updated_at = "2026-11-16T10:00:00.000+0000".into();

    let detail_v1 = IssueDetail {
        summary: v1.clone(),
        description_markdown: "v1 description".into(),
        linked_pages: vec![LinkedConfluencePage {
            page_id: "2001".into(),
            title: "Design Doc".into(),
            space_key: Some("ENG".into()),
            web_url: "https://acme.atlassian.net/wiki/spaces/ENG/pages/2001".into(),
        }],
        ..Default::default()
    };
    storage
        .upsert_issue_detail_for_site("site-a", &detail_v1)
        .unwrap();
    assert!(!storage
        .is_issue_detail_stale_for_site("site-a", "PROJ-10")
        .unwrap());

    // Newer list summary updates authoritative fields and marks cached detail stale
    let mut v2 = v1.clone();
    v2.summary = "v2 remote summary".into();
    v2.status = IssueStatus {
        id: "13".into(),
        name: "In Review".into(),
        category: StatusCategory::InProgress,
    };
    v2.sprint_id = None;
    v2.sprint_name = None;
    v2.updated_at = "2026-11-17T10:00:00.000+0000".into();
    storage
        .upsert_board_issues_for_site("site-a", 11, None, &[v2.clone()])
        .unwrap();

    assert!(storage
        .is_issue_detail_stale_for_site("site-a", "PROJ-10")
        .unwrap());
    let reconciled = storage
        .get_issue_detail_for_site("site-a", "PROJ-10")
        .unwrap()
        .unwrap();
    assert_eq!(reconciled.summary.summary, "v2 remote summary");
    assert_eq!(reconciled.summary.status.name, "In Review");
    // Non-sticky sprint cleared when remote returned None
    assert!(reconciled.summary.sprint_id.is_none());
    assert!(reconciled.summary.sprint_name.is_none());

    // Older v1 upsert must NOT regress v2
    storage.upsert_issues_for_site("site-a", &[v1]).unwrap();
    let after_old = storage.list_issues_for_site("site-a", None, 10).unwrap();
    assert_eq!(after_old[0].summary, "v2 remote summary");

    // Transient /remotelink failure preserves cached linked_pages when merging
    let mut v2_detail_503 = IssueDetail {
        summary: v2.clone(),
        description_markdown: "v2 description".into(),
        linked_pages: vec![],
        ..Default::default()
    };
    storage
        .upsert_issue_detail_for_site_merging("site-a", &mut v2_detail_503, true)
        .unwrap();
    assert_eq!(v2_detail_503.linked_pages.len(), 1);
    assert_eq!(v2_detail_503.linked_pages[0].page_id, "2001");
    assert!(!storage
        .is_issue_detail_stale_for_site("site-a", "PROJ-10")
        .unwrap());

    // Pruning board 11 on site-a detaches PROJ-10 (row and detail stay) while preserving site-b
    storage
        .upsert_board_issues_for_site("site-b", 11, None, &[v2])
        .unwrap();
    let removed = storage
        .prune_board_issues_for_site("site-a", 11, None, &[])
        .unwrap();
    assert_eq!(removed, 1);
    assert!(storage
        .get_issue_detail_for_site("site-a", "PROJ-10")
        .unwrap()
        .is_some());
    assert!(storage
        .list_board_issues_for_site("site-a", 11, None, 10)
        .unwrap()
        .is_empty());
    assert_eq!(
        storage
            .list_board_issues_for_site("site-b", 11, None, 10)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        storage
            .list_issues_for_site("site-b", None, 10)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn record_board_issues_prunes_only_on_complete_first_page() {
    let storage = Storage::open_in_memory().unwrap();
    let issues: Vec<IssueSummary> = (1..=120)
        .map(|i| sample_issue(&format!("ENG-{i}"), "ENG", &format!("Issue {i}"), None))
        .collect();
    storage
        .upsert_board_issues_for_site("default", 7, None, &issues)
        .unwrap();

    let partial = ListPage {
        items: issues[0..100].to_vec(),
        has_more: Some(true),
        next_cursor: Some("100".into()),
    };
    storage
        .record_board_issues_page_for_site("default", 7, None, &partial, true)
        .unwrap();
    assert_eq!(
        storage
            .list_board_issues_for_site("default", 7, None, 200)
            .unwrap()
            .len(),
        120
    );

    // Second page with has_more=false does not prune earlier pages either
    let second = ListPage {
        items: issues[100..120].to_vec(),
        has_more: Some(false),
        next_cursor: None,
    };
    storage
        .record_board_issues_page_for_site("default", 7, None, &second, false)
        .unwrap();
    assert_eq!(
        storage
            .list_board_issues_for_site("default", 7, None, 200)
            .unwrap()
            .len(),
        120
    );

    // Complete first page detaches missing issues from the board; their rows stay cached
    let complete_first = ListPage {
        items: issues[0..10].to_vec(),
        has_more: Some(false),
        next_cursor: None,
    };
    storage
        .record_board_issues_page_for_site("default", 7, None, &complete_first, true)
        .unwrap();
    assert_eq!(
        storage
            .list_board_issues_for_site("default", 7, None, 200)
            .unwrap()
            .len(),
        10
    );
    assert_eq!(
        storage
            .count_issues_for_site("default", Some("ENG"))
            .unwrap(),
        120
    );
}

#[test]
fn count_issues_matches_list_filter() {
    let storage = Storage::open_in_memory().unwrap();
    storage
        .upsert_issues_for_site(
            "site-a",
            &[
                sample_issue("ENG-1", "ENG", "A1", None),
                sample_issue("ENG-2", "ENG", "A2", None),
                sample_issue("OPS-1", "OPS", "A3", None),
            ],
        )
        .unwrap();
    storage
        .upsert_issues_for_site(
            "site-b",
            &[
                sample_issue("ENG-1", "ENG", "B1", None),
                sample_issue("OPS-1", "OPS", "B2", None),
            ],
        )
        .unwrap();

    for (site, proj) in [
        ("site-a", None),
        ("site-a", Some("ENG")),
        ("site-a", Some("OPS")),
        ("site-b", None),
        ("site-b", Some("ENG")),
        ("site-b", Some("NONE")),
    ] {
        let expected = storage
            .list_issues_for_site(site, proj, 1000)
            .unwrap()
            .len();
        assert_eq!(storage.count_issues_for_site(site, proj).unwrap(), expected);
    }
}

#[test]
fn list_issues_filtered_applies_status_before_limit() {
    let storage = Storage::open_in_memory().unwrap();
    // ENG-11..=ENG-60 are the 50 newest rows and Done; ENG-1..=ENG-10 are older and open.
    let issues: Vec<IssueSummary> = (1..=60)
        .map(|i| {
            let mut issue = sample_issue(&format!("ENG-{i}"), "ENG", &format!("Issue {i}"), None);
            issue.updated_at = format!("2026-11-20T10:{:02}:{:02}Z", i / 60, i % 60);
            if i > 10 {
                issue.status = IssueStatus {
                    id: "3".into(),
                    name: "Done".into(),
                    category: StatusCategory::Done,
                };
            }
            if i <= 3 {
                issue.assignee = Some(UserSummary {
                    id: "acct-me".into(),
                    display_name: "Me".into(),
                    ..Default::default()
                });
            }
            issue
        })
        .collect();
    storage.upsert_issues_for_site("site-a", &issues).unwrap();

    // Filtering after the limit is what used to return nothing.
    let newest = storage.list_issues_for_site("site-a", None, 50).unwrap();
    assert!(newest.iter().all(|i| i.status.name == "Done"));

    let in_progress = IssueListFilter {
        status_contains: Some(" progress "),
        ..Default::default()
    };
    let open = storage
        .list_issues_filtered_for_site("site-a", &in_progress, 50)
        .unwrap();
    assert_eq!(open.len(), 10);
    assert_eq!(
        storage
            .count_issues_filtered_for_site("site-a", &in_progress)
            .unwrap(),
        10
    );
    assert_eq!(
        storage
            .count_issues_filtered_for_site("site-a", &IssueListFilter::default())
            .unwrap(),
        60
    );
    assert!(open.iter().all(|i| i.status.name == "In Progress"));
    let keys = |rows: &[IssueSummary]| rows.iter().map(|i| i.key.clone()).collect::<Vec<_>>();
    assert_eq!(
        keys(
            &storage
                .list_issues_filtered_for_site("site-a", &in_progress, 3)
                .unwrap()
        ),
        ["ENG-10", "ENG-9", "ENG-8"],
        "newest matches first, limit counts matches"
    );

    let open_only = IssueListFilter {
        open_only: true,
        ..Default::default()
    };
    assert_eq!(
        storage
            .list_issues_filtered_for_site("site-a", &open_only, 50)
            .unwrap()
            .len(),
        10
    );

    let mine = IssueListFilter {
        project: Some("ENG"),
        assignee_id: Some("acct-me"),
        ..Default::default()
    };
    assert_eq!(
        keys(
            &storage
                .list_issues_filtered_for_site("site-a", &mine, 50)
                .unwrap()
        ),
        ["ENG-3", "ENG-2", "ENG-1"]
    );
    let other_project = IssueListFilter {
        project: Some("OPS"),
        ..Default::default()
    };
    assert!(storage
        .list_issues_filtered_for_site("site-a", &other_project, 50)
        .unwrap()
        .is_empty());
    assert!(storage
        .list_issues_filtered_for_site("site-b", &open_only, 50)
        .unwrap()
        .is_empty());
}

/// `(board_id, sprint_id, sprint_name)` of a cached issue row, or `None` when the row is gone.
fn issue_row_refs(
    storage: &Storage,
    site_id: &str,
    key: &str,
) -> Option<(Option<i64>, Option<i64>, Option<String>)> {
    let conn = storage.lock_conn().unwrap();
    conn.query_row(
        "SELECT board_id, sprint_id, sprint_name FROM issues WHERE site_id = ?1 AND key = ?2",
        params![site_id, key],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()
    .unwrap()
}

fn board_sprint_links(storage: &Storage, site_id: &str) -> Vec<(i64, i64)> {
    let conn = storage.lock_conn().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT board_id, sprint_id FROM board_sprints WHERE site_id = ?1 ORDER BY board_id, sprint_id",
        )
        .unwrap();
    let rows = stmt
        .query_map([site_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
}

#[test]
fn prune_board_issues_detaches_instead_of_deleting() {
    let storage = Storage::open_in_memory().unwrap();
    let kept = sample_issue("ENG-1", "ENG", "Kept sprint work", Some(42));
    let gone = sample_issue("ENG-2", "ENG", "Carried over migration task", Some(42));
    storage
        .upsert_board_issues_for_site("site-a", 7, Some(42), &[kept, gone.clone()])
        .unwrap();
    storage
        .upsert_issue_detail_for_site(
            "site-a",
            &IssueDetail {
                summary: gone,
                description_markdown: "Rollback checklist".into(),
                ..Default::default()
            },
        )
        .unwrap();

    let detached = storage
        .prune_board_issues_for_site("site-a", 7, Some(42), &["ENG-1".to_string()])
        .unwrap();
    assert_eq!(detached, 1);

    // The row survives with its sprint cleared and its board kept.
    assert_eq!(
        issue_row_refs(&storage, "site-a", "ENG-2"),
        Some((Some(7), None, None))
    );
    assert_eq!(
        issue_row_refs(&storage, "site-a", "ENG-1"),
        Some((Some(7), Some(42), Some("Sprint 42".to_string())))
    );
    // Cached detail and the search entry survive too.
    let detail = storage
        .get_issue_detail_for_site("site-a", "ENG-2")
        .unwrap()
        .unwrap();
    assert_eq!(detail.description_markdown, "Rollback checklist");
    let hits = storage
        .search_issues_scoped("migration", Some("site-a"), 10)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].1.id_or_key, "ENG-2");
    assert_eq!(
        storage
            .list_issues_for_site("site-a", Some("ENG"), 10)
            .unwrap()
            .len(),
        2
    );
    // It is no longer part of the sprint view.
    let in_sprint = storage
        .list_board_issues_for_site("site-a", 7, Some(42), 50)
        .unwrap();
    assert_eq!(in_sprint.len(), 1);
    assert_eq!(in_sprint[0].key, "ENG-1");
}

#[test]
fn prune_board_scope_clears_board_id_only() {
    let storage = Storage::open_in_memory().unwrap();
    let on_board = [
        sample_issue("ENG-1", "ENG", "Still on the board", Some(42)),
        sample_issue("ENG-2", "ENG", "Left the board", Some(42)),
    ];
    storage
        .upsert_board_issues_for_site("site-a", 7, None, &on_board)
        .unwrap();
    storage
        .upsert_board_issues_for_site("site-b", 7, None, &on_board)
        .unwrap();
    storage
        .upsert_board_issues_for_site(
            "site-a",
            8,
            None,
            &[sample_issue("ENG-3", "ENG", "Other board", None)],
        )
        .unwrap();

    let detached = storage
        .prune_board_issues_for_site("site-a", 7, None, &["ENG-1".to_string()])
        .unwrap();
    assert_eq!(detached, 1);

    // Only the board link is cleared; the sprint stays.
    let sprint = Some("Sprint 42".to_string());
    assert_eq!(
        issue_row_refs(&storage, "site-a", "ENG-2"),
        Some((None, Some(42), sprint.clone()))
    );
    assert_eq!(
        issue_row_refs(&storage, "site-a", "ENG-1"),
        Some((Some(7), Some(42), sprint.clone()))
    );
    // Other boards and other sites are untouched.
    assert_eq!(
        issue_row_refs(&storage, "site-a", "ENG-3"),
        Some((Some(8), None, None))
    );
    assert_eq!(
        issue_row_refs(&storage, "site-b", "ENG-2"),
        Some((Some(7), Some(42), sprint))
    );
    // No board or sprint row is cached here, so the board listing has no project or sprint
    // fallback to bring ENG-2 back.
    let listed = storage
        .list_board_issues_for_site("site-a", 7, None, 50)
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].key, "ENG-1");
}

#[test]
fn shared_sprint_is_listed_under_both_boards() {
    let storage = Storage::open_in_memory().unwrap();
    let sprint = |id: i64, board_id: i64| SprintSummary {
        id,
        board_id,
        origin_board_id: Some(10),
        name: format!("Sprint {id}"),
        state: "active".into(),
        ..Default::default()
    };
    storage
        .upsert_sprints_for_site("site-a", &[sprint(7, 10)])
        .unwrap();
    storage
        .upsert_sprints_for_site("site-a", &[sprint(7, 20)])
        .unwrap();

    for board in [10, 20] {
        let listed = storage.list_sprints_for_site("site-a", board).unwrap();
        assert_eq!(listed.len(), 1, "board {board}");
        assert_eq!(listed[0].id, 7);
        assert_eq!(listed[0].board_id, board);
        assert_eq!(listed[0].origin_board_id, Some(10));
    }
    assert!(storage
        .list_sprints_for_site("site-a", 30)
        .unwrap()
        .is_empty());
    assert!(storage
        .list_sprints_for_site("site-b", 10)
        .unwrap()
        .is_empty());
    assert_eq!(
        board_sprint_links(&storage, "site-a"),
        vec![(10, 7), (20, 7)]
    );

    // A sprint seen only through a borrowing board is linked to its owning board as well.
    storage
        .upsert_sprints_for_site("site-a", &[sprint(8, 20)])
        .unwrap();
    let owner_ids: Vec<i64> = storage
        .list_sprints_for_site("site-a", 10)
        .unwrap()
        .iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(owner_ids, vec![8, 7]);
}

#[test]
fn board_sprints_backfilled_from_existing_sprints() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("cache_without_board_sprints.db");
    {
        // A schema v2 cache written before `board_sprints` existed.
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE sprints (
                site_id TEXT NOT NULL DEFAULT 'default',
                id INTEGER NOT NULL,
                board_id INTEGER NOT NULL,
                name TEXT NOT NULL,
                state TEXT NOT NULL,
                start_date TEXT,
                end_date TEXT,
                goal TEXT,
                PRIMARY KEY (site_id, id)
            );
            INSERT INTO sprints (site_id, id, board_id, name, state)
            VALUES ('default', 77, 7, 'Sprint 77', 'active'),
                   ('site-a', 78, 9, 'Sprint 78', 'future');
            PRAGMA user_version = 2;
            ",
        )
        .unwrap();
    }

    let storage = Storage::open(&db_path).unwrap();
    let default_sprints = storage.list_sprints_for_site(DEFAULT_SITE_ID, 7).unwrap();
    assert_eq!(default_sprints.len(), 1);
    assert_eq!(default_sprints[0].id, 77);
    assert_eq!(default_sprints[0].board_id, 7);
    let site_a_sprints = storage.list_sprints_for_site("site-a", 9).unwrap();
    assert_eq!(site_a_sprints.len(), 1);
    assert_eq!(site_a_sprints[0].id, 78);
    {
        let conn = storage.lock_conn().unwrap();
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 2);
    }

    // Re-opening repeats the backfill without duplicating links.
    drop(storage);
    let reopened = Storage::open(&db_path).unwrap();
    assert_eq!(
        board_sprint_links(&reopened, DEFAULT_SITE_ID),
        vec![(7, 77)]
    );
    assert_eq!(board_sprint_links(&reopened, "site-a"), vec![(9, 78)]);
}

#[test]
fn compare_updated_at_empty_incoming_is_older() {
    use std::cmp::Ordering;

    let ts = "2026-11-15T10:00:00Z";
    assert_eq!(compare_updated_at("", ts), Ordering::Less);
    assert_eq!(compare_updated_at("   ", ts), Ordering::Less);
    // Unchanged orderings.
    assert_eq!(compare_updated_at("", ""), Ordering::Greater);
    assert_eq!(compare_updated_at(ts, ""), Ordering::Greater);
    assert_eq!(compare_updated_at(ts, ts), Ordering::Equal);
    assert_eq!(
        compare_updated_at("2026-11-14T10:00:00Z", ts),
        Ordering::Less
    );
    assert_eq!(
        compare_updated_at("2026-11-16T10:00:00Z", ts),
        Ordering::Greater
    );
}

#[test]
fn upsert_summary_with_empty_updated_at_keeps_existing_timestamp() {
    let storage = Storage::open_in_memory().unwrap();
    let first = sample_issue("ENG-1", "ENG", "Original summary", None);
    storage
        .upsert_issues_for_site("site-a", std::slice::from_ref(&first))
        .unwrap();

    let mut untimed = first.clone();
    untimed.summary = "Untimed copy".into();
    untimed.updated_at = String::new();
    storage
        .upsert_issues_for_site("site-a", &[untimed.clone()])
        .unwrap();
    assert_eq!(
        storage
            .get_issue_row_updated_at_for_site("site-a", "ENG-1")
            .unwrap()
            .as_deref(),
        Some(first.updated_at.as_str())
    );

    // Listed on a board without a timestamp: only the board/sprint link is filled in.
    storage
        .upsert_board_issues_for_site("site-a", 7, Some(42), &[untimed])
        .unwrap();
    assert_eq!(
        issue_row_refs(&storage, "site-a", "ENG-1"),
        Some((Some(7), Some(42), None))
    );
    let rows = storage.list_issues_for_site("site-a", None, 10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].summary, "Original summary");
    assert_eq!(rows[0].updated_at, first.updated_at);
}

#[test]
fn upsert_detail_with_empty_updated_at_is_stored_and_keeps_timestamp() {
    let storage = Storage::open_in_memory().unwrap();
    let first = sample_issue("ENG-1", "ENG", "Original summary", None);
    storage
        .upsert_issues_for_site("site-a", std::slice::from_ref(&first))
        .unwrap();

    let mut untimed = first.clone();
    untimed.updated_at = String::new();
    storage
        .upsert_issue_detail_for_site(
            "site-a",
            &IssueDetail {
                summary: untimed,
                description_markdown: "Fetched without a timestamp".into(),
                ..Default::default()
            },
        )
        .unwrap();

    let detail = storage
        .get_issue_detail_for_site("site-a", "ENG-1")
        .unwrap()
        .expect("detail without a timestamp must still be stored");
    assert_eq!(detail.description_markdown, "Fetched without a timestamp");
    assert_eq!(detail.summary.updated_at, first.updated_at);
    assert_eq!(
        storage
            .get_issue_detail_updated_at_for_site("site-a", "ENG-1")
            .unwrap()
            .as_deref(),
        Some(first.updated_at.as_str())
    );
    assert!(!storage
        .is_issue_detail_stale_for_site("site-a", "ENG-1")
        .unwrap());
}

#[test]
fn update_issue_comments_keeps_server_total() {
    let storage = Storage::open_in_memory().unwrap();
    let issue = sample_issue("ENG-1", "ENG", "Busy thread", None);
    storage
        .upsert_issue_detail_for_site(
            "site-a",
            &IssueDetail {
                summary: issue,
                ..Default::default()
            },
        )
        .unwrap();
    let comments: Vec<IssueComment> = (1..=3)
        .map(|i| IssueComment {
            id: i.to_string(),
            issue_key: "ENG-1".into(),
            body_markdown: format!("Comment {i}"),
            ..Default::default()
        })
        .collect();
    let cached = |storage: &Storage| {
        let detail = storage
            .get_issue_detail_for_site("site-a", "ENG-1")
            .unwrap()
            .unwrap();
        let row_count = storage.list_issues_for_site("site-a", None, 10).unwrap()[0].comment_count;
        assert_eq!(detail.summary.comment_count, row_count);
        (detail.comments.len(), row_count)
    };

    // The server reported 130 comments; only 3 were loaded.
    storage
        .update_issue_comments_for_site_with_total("site-a", "ENG-1", &comments, Some(130))
        .unwrap();
    assert_eq!(cached(&storage), (3, 130));

    // A total below what was loaded never undercounts.
    storage
        .update_issue_comments_for_site_with_total("site-a", "ENG-1", &comments, Some(2))
        .unwrap();
    assert_eq!(cached(&storage), (3, 3));

    // Without a total the count is the number of comments, as before.
    storage
        .update_issue_comments_for_site_with_total("site-a", "ENG-1", &comments, Some(130))
        .unwrap();
    storage
        .update_issue_comments_for_site("site-a", "ENG-1", &comments[..2])
        .unwrap();
    assert_eq!(cached(&storage), (2, 2));
}

#[test]
fn fts_rowid_alignment_delete_skip_and_legacy_migration() {
    // 1) Verify fresh DB aligns issues_fts.rowid == issues.rowid, skips unchanged re-upsert,
    //    and removes FTS entries via rowid on delete.
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("fts_rowid_test.db");
    {
        let storage = Storage::open(&db_path).unwrap();
        let a = sample_issue("ENG-1", "ENG", "Quantum flux capacitor", None);
        let b = sample_issue("ENG-2", "ENG", "Nebula hyperdrive engine", None);
        storage
            .upsert_issues_for_site("site-a", &[a.clone(), b])
            .unwrap();

        {
            let conn = storage.lock_conn().unwrap();
            let issue_rowid: i64 = conn
                .query_row(
                    "SELECT rowid FROM issues WHERE site_id = 'site-a' AND key = 'ENG-1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let fts_rowid: i64 = conn
                .query_row(
                    "SELECT rowid FROM issues_fts WHERE site_id = 'site-a' AND issue_key = 'ENG-1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(fts_rowid, issue_rowid);
        }

        // Re-upserting with identical indexed fields preserves FTS hit and rowid.
        let mut same_text = a.clone();
        same_text.updated_at = "2026-11-28T00:00:00Z".into();
        same_text.comment_count = 9;
        storage
            .upsert_issues_for_site("site-a", &[same_text])
            .unwrap();
        let hits = storage
            .search_issues_scoped("capacitor", Some("site-a"), 10)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1.id_or_key, "ENG-1");

        // Delete removes from both issues and issues_fts via rowid.
        storage.delete_issue_for_site("site-a", "ENG-1").unwrap();
        let after_del = storage
            .search_issues_scoped("capacitor", Some("site-a"), 10)
            .unwrap();
        assert!(after_del.is_empty());
        let remaining = storage
            .search_issues_scoped("hyperdrive", Some("site-a"), 10)
            .unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].1.id_or_key, "ENG-2");
    }

    // 2) Simulate a legacy v2 DB whose issues_fts rowid is misaligned and cache_meta flag is absent.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute("DELETE FROM cache_meta WHERE key = 'fts_rowid_aligned'", [])
            .unwrap();
        conn.execute("DELETE FROM issues_fts", []).unwrap();
        conn.execute(
            "INSERT INTO issues_fts (rowid, site_id, issue_key, project_key, summary, description_text, labels_text)
             VALUES (9999, 'site-a', 'ENG-2', 'ENG', 'Nebula hyperdrive engine', 'legacy description', 'rocket')",
            [],
        )
        .unwrap();
    }

    let reopened = Storage::open(&db_path).unwrap();
    {
        let conn = reopened.lock_conn().unwrap();
        let issue_rowid: i64 = conn
            .query_row(
                "SELECT rowid FROM issues WHERE site_id = 'site-a' AND key = 'ENG-2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let fts_rowid: i64 = conn
            .query_row(
                "SELECT rowid FROM issues_fts WHERE site_id = 'site-a' AND issue_key = 'ENG-2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            fts_rowid, issue_rowid,
            "migration must align issues_fts.rowid to issues.rowid"
        );
    }
    let hits = reopened
        .search_issues_scoped("rocket", Some("site-a"), 10)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].1.id_or_key, "ENG-2");
}

#[test]
fn count_issues_filtered_matches_list_across_filters() {
    let storage = Storage::open_in_memory().unwrap();
    let make = |key: &str,
                project: &str,
                status: &str,
                category: StatusCategory,
                assignee: Option<&str>| {
        let mut issue = sample_issue(key, project, &format!("Summary {key}"), None);
        issue.status = IssueStatus {
            id: "1".into(),
            name: status.into(),
            category,
        };
        issue.assignee = assignee.map(|id| UserSummary {
            id: id.into(),
            display_name: id.into(),
            ..Default::default()
        });
        issue
    };

    let items = vec![
        make(
            "ENG-1",
            "ENG",
            "In Progress",
            StatusCategory::InProgress,
            Some("u1"),
        ),
        make("ENG-2", "ENG", "Done", StatusCategory::Done, Some("u1")),
        make(
            "ENG-3",
            "ENG",
            "진행 중",
            StatusCategory::InProgress,
            Some("u2"),
        ),
        make("ENG-4", "ENG", "To Do", StatusCategory::Todo, None),
        make(
            "OPS-1",
            "OPS",
            "In Review",
            StatusCategory::InProgress,
            Some("u1"),
        ),
        make("OPS-2", "OPS", "완료", StatusCategory::Done, Some("u2")),
    ];
    storage.upsert_issues_for_site("site-a", &items).unwrap();

    let cases = [
        IssueListFilter::default(),
        IssueListFilter {
            project: Some("ENG"),
            ..Default::default()
        },
        IssueListFilter {
            status_contains: Some("progress"),
            ..Default::default()
        },
        IssueListFilter {
            status_contains: Some("진행"),
            ..Default::default()
        },
        IssueListFilter {
            assignee_id: Some("u1"),
            ..Default::default()
        },
        IssueListFilter {
            open_only: true,
            ..Default::default()
        },
        IssueListFilter {
            project: Some("ENG"),
            assignee_id: Some("u1"),
            open_only: true,
            status_contains: Some("PROG"),
        },
        IssueListFilter {
            project: Some("OPS"),
            status_contains: Some("완료"),
            assignee_id: Some("u2"),
            open_only: false,
        },
        IssueListFilter {
            project: Some("OPS"),
            status_contains: Some("완료"),
            assignee_id: Some("u2"),
            open_only: true,
        },
    ];

    for filter in &cases {
        let listed = storage
            .list_issues_filtered_for_site("site-a", filter, usize::MAX)
            .unwrap();
        let counted = storage
            .count_issues_filtered_for_site("site-a", filter)
            .unwrap();
        assert_eq!(
            counted,
            listed.len(),
            "parity mismatch for filter {filter:?}"
        );
    }
}
