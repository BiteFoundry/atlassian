use std::path::Path;

use bitefoundry_sqlite::{column_exists, table_exists};
use rusqlite::{params, Connection};
use tempfile::tempdir;

use super::*;
use crate::models::{
    BoardSummary, IssueDetail, IssueStatus, IssueSummary, IssueType, PageDetail, PageSummary,
    ProjectSummary, SearchHitKind, SpaceSummary, SprintSummary, StatusCategory,
};

fn make_project(key: &str, name: &str) -> ProjectSummary {
    ProjectSummary {
        id: format!("proj-{key}"),
        key: key.to_string(),
        name: name.to_string(),
        project_type: "software".into(),
        lead_name: None,
        avatar_url: None,
        pinned: false,
    }
}

fn make_board(id: i64, name: &str, project_key: &str) -> BoardSummary {
    BoardSummary {
        id,
        name: name.to_string(),
        board_type: "scrum".into(),
        project_key: Some(project_key.to_string()),
        project_name: Some("Engineering".into()),
        columns_fallback: false,
        columns: vec![],
    }
}

fn make_sprint(id: i64, board_id: i64, name: &str) -> SprintSummary {
    SprintSummary {
        id,
        board_id,
        origin_board_id: None,
        name: name.to_string(),
        state: "active".into(),
        start_date: None,
        end_date: None,
        goal: None,
    }
}

fn make_issue(
    key: &str,
    project_key: &str,
    summary: &str,
    updated_at: &str,
    category: StatusCategory,
    site_host: &str,
) -> IssueSummary {
    IssueSummary {
        id: format!("id-{key}"),
        key: key.to_string(),
        project_key: project_key.to_string(),
        summary: summary.to_string(),
        status: IssueStatus {
            id: "1".into(),
            name: category.badge_label().into(),
            category,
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
        labels: vec!["federation".into()],
        story_points: Some(2.0),
        sprint_id: Some(10),
        sprint_name: Some("Sprint 10".into()),
        comment_count: 0,
        attachment_count: 0,
        created_at: "2026-11-01T00:00:00Z".into(),
        updated_at: updated_at.to_string(),
        web_url: format!("https://{site_host}/browse/{key}"),
    }
}

fn make_space(key: &str, name: &str, site_host: &str) -> SpaceSummary {
    SpaceSummary {
        id: format!("sp-{key}"),
        key: key.to_string(),
        name: name.to_string(),
        space_type: "global".into(),
        homepage_id: Some("100".into()),
        description: Some(format!("{name} docs")),
        web_url: format!("https://{site_host}/wiki/spaces/{key}"),
        pinned: false,
    }
}

fn make_page(
    id: &str,
    space_key: &str,
    title: &str,
    updated_at: &str,
    site_host: &str,
) -> PageSummary {
    PageSummary {
        id: id.to_string(),
        space_id: format!("sp-{space_key}"),
        space_key: space_key.to_string(),
        parent_id: None,
        title: title.to_string(),
        status: "current".into(),
        version_number: 1,
        author_id: None,
        author_name: Some("Author".into()),
        updated_at: updated_at.to_string(),
        position: 1,
        has_children: None,
        web_url: format!("https://{site_host}/wiki/spaces/{space_key}/pages/{id}"),
    }
}

#[test]
fn test_site_registry_lifecycle_and_delete_site_data() {
    let storage = Storage::open_in_memory().unwrap();
    let acme = SiteRecord {
        site_id: "acme-cloud".into(),
        name: "Acme Cloud".into(),
        site_url: "https://acme.atlassian.net".into(),
        deployment: "cloud".into(),
        enabled: true,
        last_synced_at: None,
        last_error: None,
    };
    let corp = SiteRecord {
        site_id: "corp-dc".into(),
        name: "Corp Data Center".into(),
        site_url: "https://jira.corp.internal".into(),
        deployment: "datacenter".into(),
        enabled: true,
        last_synced_at: None,
        last_error: None,
    };
    storage.upsert_site(&acme).unwrap();
    storage.upsert_site(&corp).unwrap();

    storage
        .record_site_sync("acme-cloud", "2026-11-19T10:00:00Z", None)
        .unwrap();
    storage
        .record_site_sync("corp-dc", "2026-11-19T10:05:00Z", Some("HTTP 503"))
        .unwrap();

    let sites = storage.list_sites().unwrap();
    assert_eq!(sites.len(), 2);
    let acme_loaded = storage.get_site("acme-cloud").unwrap().unwrap();
    assert_eq!(
        acme_loaded.last_synced_at.as_deref(),
        Some("2026-11-19T10:00:00Z")
    );
    assert_eq!(acme_loaded.last_error, None);

    let corp_loaded = storage.get_site("corp-dc").unwrap().unwrap();
    assert_eq!(corp_loaded.last_error.as_deref(), Some("HTTP 503"));

    let mut corp_renamed = corp.clone();
    corp_renamed.name = "Corp On-Prem".into();
    storage.upsert_site(&corp_renamed).unwrap();
    let corp_after = storage.get_site("corp-dc").unwrap().unwrap();
    assert_eq!(corp_after.name, "Corp On-Prem");
    assert_eq!(corp_after.last_error.as_deref(), Some("HTTP 503"));

    storage
        .upsert_projects_for_site("acme-cloud", &[make_project("ENG", "Acme Eng")])
        .unwrap();
    storage
        .upsert_projects_for_site("corp-dc", &[make_project("ENG", "Corp Eng")])
        .unwrap();
    storage
        .upsert_issues_for_site(
            "acme-cloud",
            &[make_issue(
                "ENG-1",
                "ENG",
                "Acme deployment task",
                "2026-11-19T10:00:00Z",
                StatusCategory::InProgress,
                "acme.atlassian.net",
            )],
        )
        .unwrap();
    storage
        .upsert_issues_for_site(
            "corp-dc",
            &[make_issue(
                "ENG-1",
                "ENG",
                "Corp deployment task",
                "2026-11-19T11:00:00Z",
                StatusCategory::InProgress,
                "jira.corp.internal",
            )],
        )
        .unwrap();

    storage.delete_site_data("acme-cloud").unwrap();
    assert!(storage.get_site("acme-cloud").unwrap().is_none());
    assert_eq!(
        storage.cache_counts_for_site("acme-cloud").unwrap().issues,
        0
    );
    assert_eq!(storage.cache_counts_for_site("corp-dc").unwrap().issues, 1);
    assert_eq!(
        storage.cache_counts_for_site("corp-dc").unwrap().projects,
        1
    );

    let hits = storage
        .unified_search_scoped("deployment", None, 10)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0, "corp-dc");
}

#[test]
fn test_multi_site_collision_isolation_and_federated_search() {
    let storage = Storage::open_in_memory().unwrap();

    storage
        .upsert_site(&SiteRecord {
            site_id: "acme-cloud".into(),
            name: "Acme Cloud".into(),
            site_url: "https://acme.atlassian.net".into(),
            deployment: "cloud".into(),
            enabled: true,
            last_synced_at: None,
            last_error: None,
        })
        .unwrap();
    storage
        .upsert_site(&SiteRecord {
            site_id: "corp-dc".into(),
            name: "Corp DC".into(),
            site_url: "https://jira.corp.internal".into(),
            deployment: "datacenter".into(),
            enabled: true,
            last_synced_at: None,
            last_error: None,
        })
        .unwrap();

    storage
        .upsert_projects_for_site("acme-cloud", &[make_project("ENG", "Acme Cloud Eng")])
        .unwrap();
    storage
        .upsert_projects_for_site("corp-dc", &[make_project("ENG", "Corp DC Eng")])
        .unwrap();

    storage
        .upsert_boards_for_site("acme-cloud", &[make_board(1, "Acme Board", "ENG")])
        .unwrap();
    storage
        .upsert_boards_for_site("corp-dc", &[make_board(1, "Corp Board", "ENG")])
        .unwrap();

    storage
        .upsert_sprints_for_site("acme-cloud", &[make_sprint(10, 1, "Acme Sprint 10")])
        .unwrap();
    storage
        .upsert_sprints_for_site("corp-dc", &[make_sprint(10, 1, "Corp Sprint 10")])
        .unwrap();

    let acme_issue = make_issue(
        "ENG-1",
        "ENG",
        "Acme OAuth federation gateway",
        "2026-11-19T09:00:00Z",
        StatusCategory::InProgress,
        "acme.atlassian.net",
    );
    let corp_issue = make_issue(
        "ENG-1",
        "ENG",
        "Corp PAT federation gateway",
        "2026-11-19T12:00:00Z",
        StatusCategory::Todo,
        "jira.corp.internal",
    );
    let corp_done_issue = make_issue(
        "ENG-2",
        "ENG",
        "Corp completed migration",
        "2026-11-19T13:00:00Z",
        StatusCategory::Done,
        "jira.corp.internal",
    );

    storage
        .upsert_issue_detail_for_site(
            "acme-cloud",
            &IssueDetail {
                summary: acme_issue.clone(),
                description_markdown: "Acme Cloud detailed description".into(),
                ..Default::default()
            },
        )
        .unwrap();
    storage
        .upsert_issue_detail_for_site(
            "corp-dc",
            &IssueDetail {
                summary: corp_issue.clone(),
                description_markdown: "Corp DC detailed description".into(),
                ..Default::default()
            },
        )
        .unwrap();
    storage
        .upsert_issues_for_site("corp-dc", &[corp_done_issue])
        .unwrap();

    storage
        .upsert_spaces_for_site(
            "acme-cloud",
            &[make_space("DOCS", "Acme Docs", "acme.atlassian.net")],
        )
        .unwrap();
    storage
        .upsert_spaces_for_site(
            "corp-dc",
            &[make_space("DOCS", "Corp Docs", "jira.corp.internal")],
        )
        .unwrap();

    let acme_page = make_page(
        "100",
        "DOCS",
        "Acme Federation Runbook",
        "2026-11-19T08:00:00Z",
        "acme.atlassian.net",
    );
    let corp_page = make_page(
        "100",
        "DOCS",
        "Corp Federation Runbook",
        "2026-11-19T11:00:00Z",
        "jira.corp.internal",
    );
    storage
        .upsert_page_detail_for_site(
            "acme-cloud",
            &PageDetail {
                summary: acme_page.clone(),
                body_markdown: "Acme Cloud gateway runbook steps".into(),
                ..Default::default()
            },
        )
        .unwrap();
    storage
        .upsert_page_detail_for_site(
            "corp-dc",
            &PageDetail {
                summary: corp_page.clone(),
                body_markdown: "Corp DC gateway runbook steps".into(),
                ..Default::default()
            },
        )
        .unwrap();

    let all_projects = storage.list_projects_all_sites().unwrap();
    assert_eq!(all_projects.len(), 2);
    assert_eq!(
        storage.list_projects_for_site("acme-cloud").unwrap()[0].name,
        "Acme Cloud Eng"
    );
    assert_eq!(
        storage.list_projects_for_site("corp-dc").unwrap()[0].name,
        "Corp DC Eng"
    );

    let all_boards = storage.list_boards_all_sites(Some("ENG")).unwrap();
    assert_eq!(all_boards.len(), 2);
    assert_eq!(
        storage.list_boards_for_site("acme-cloud", None).unwrap()[0].name,
        "Acme Board"
    );
    assert_eq!(
        storage.list_boards_for_site("corp-dc", None).unwrap()[0].name,
        "Corp Board"
    );

    assert_eq!(
        storage.list_sprints_for_site("acme-cloud", 1).unwrap()[0].name,
        "Acme Sprint 10"
    );
    assert_eq!(
        storage.list_sprints_for_site("corp-dc", 1).unwrap()[0].name,
        "Corp Sprint 10"
    );

    let all_spaces = storage.list_spaces_all_sites().unwrap();
    assert_eq!(all_spaces.len(), 2);
    assert_eq!(
        storage.list_spaces_for_site("acme-cloud").unwrap()[0].name,
        "Acme Docs"
    );
    assert_eq!(
        storage.list_spaces_for_site("corp-dc").unwrap()[0].name,
        "Corp Docs"
    );

    let acme_issue_detail = storage
        .get_issue_detail_for_site("acme-cloud", "ENG-1")
        .unwrap()
        .unwrap();
    let corp_issue_detail = storage
        .get_issue_detail_for_site("corp-dc", "ENG-1")
        .unwrap()
        .unwrap();
    assert_eq!(
        acme_issue_detail.description_markdown,
        "Acme Cloud detailed description"
    );
    assert_eq!(
        corp_issue_detail.description_markdown,
        "Corp DC detailed description"
    );

    let acme_page_detail = storage
        .get_page_detail_for_site("acme-cloud", "100")
        .unwrap()
        .unwrap();
    let corp_page_detail = storage
        .get_page_detail_for_site("corp-dc", "100")
        .unwrap()
        .unwrap();
    assert_eq!(
        acme_page_detail.body_markdown,
        "Acme Cloud gateway runbook steps"
    );
    assert_eq!(
        corp_page_detail.body_markdown,
        "Corp DC gateway runbook steps"
    );

    let acme_only = storage
        .unified_search_scoped("gateway", Some("acme-cloud"), 10)
        .unwrap();
    assert_eq!(acme_only.len(), 2);
    assert!(acme_only.iter().all(|(sid, _)| sid == "acme-cloud"));

    let corp_only = storage
        .unified_search_scoped("gateway", Some("corp-dc"), 10)
        .unwrap();
    assert_eq!(corp_only.len(), 2);
    assert!(corp_only.iter().all(|(sid, _)| sid == "corp-dc"));

    let federated = storage.unified_search_scoped("gateway", None, 10).unwrap();
    assert_eq!(federated.len(), 4);
    assert_eq!(
        federated
            .iter()
            .filter(|(_, h)| h.kind == SearchHitKind::JiraIssue && h.id_or_key == "ENG-1")
            .count(),
        2
    );
    assert_eq!(
        federated
            .iter()
            .filter(|(_, h)| h.kind == SearchHitKind::ConfluencePage && h.id_or_key == "100")
            .count(),
        2
    );

    let by_key = storage.unified_search_scoped("ENG-1", None, 10).unwrap();
    assert_eq!(by_key.len(), 2);

    let my_work = storage.list_my_work_all_sites(10).unwrap();
    assert_eq!(my_work.len(), 2);
    assert_eq!(my_work[0].0, "corp-dc");
    assert_eq!(my_work[0].1.key, "ENG-1");
    assert_eq!(my_work[1].0, "acme-cloud");
    assert_eq!(my_work[1].1.key, "ENG-1");

    storage
        .upsert_site(&SiteRecord {
            site_id: "corp-dc".into(),
            name: "Corp DC".into(),
            site_url: "https://jira.corp.internal".into(),
            deployment: "datacenter".into(),
            enabled: false,
            last_synced_at: None,
            last_error: None,
        })
        .unwrap();
    let my_work_after_disable = storage.list_my_work_all_sites(10).unwrap();
    assert_eq!(my_work_after_disable.len(), 1);
    assert_eq!(my_work_after_disable[0].0, "acme-cloud");

    let acme_counts = storage.cache_counts_for_site("acme-cloud").unwrap();
    assert_eq!(acme_counts.issues, 1);
    assert_eq!(acme_counts.pages, 1);
    let corp_counts = storage.cache_counts_for_site("corp-dc").unwrap();
    assert_eq!(corp_counts.issues, 2);
    assert_eq!(corp_counts.pages, 1);
    assert_eq!(
        storage.issue_and_page_counts_for_site("corp-dc").unwrap(),
        (2, 1)
    );
    assert_eq!(storage.cache_counts().unwrap().issues, 3);
}

#[test]
fn test_korean_2char_search_across_multiple_sites() {
    let storage = Storage::open_in_memory().unwrap();

    storage
        .upsert_issues_for_site(
            "acme-cloud",
            &[make_issue(
                "ENG-1",
                "ENG",
                "클라우드 배포 파이프라인 점검",
                "2026-11-19T09:00:00Z",
                StatusCategory::InProgress,
                "acme.atlassian.net",
            )],
        )
        .unwrap();
    storage
        .upsert_issues_for_site(
            "corp-dc",
            &[make_issue(
                "ENG-1",
                "ENG",
                "사내 배포 승인 자동화",
                "2026-11-19T10:00:00Z",
                StatusCategory::Todo,
                "jira.corp.internal",
            )],
        )
        .unwrap();

    storage
        .upsert_pages_for_site(
            "acme-cloud",
            &[make_page(
                "100",
                "DOCS",
                "배포 체크리스트 (Cloud)",
                "2026-11-19T08:00:00Z",
                "acme.atlassian.net",
            )],
        )
        .unwrap();
    storage
        .upsert_pages_for_site(
            "corp-dc",
            &[make_page(
                "100",
                "DOCS",
                "배포 체크리스트 (DC)",
                "2026-11-19T11:00:00Z",
                "jira.corp.internal",
            )],
        )
        .unwrap();

    let all_hits = storage.unified_search_scoped("배포", None, 20).unwrap();
    assert_eq!(all_hits.len(), 4);
    assert_eq!(
        all_hits
            .iter()
            .filter(|(sid, _)| sid == "acme-cloud")
            .count(),
        2
    );
    assert_eq!(
        all_hits.iter().filter(|(sid, _)| sid == "corp-dc").count(),
        2
    );

    let acme_hits = storage
        .unified_search_scoped("배포", Some("acme-cloud"), 20)
        .unwrap();
    assert_eq!(acme_hits.len(), 2);
    assert!(acme_hits.iter().all(|(sid, _)| sid == "acme-cloud"));

    let corp_hits = storage
        .unified_search_scoped("승인", Some("corp-dc"), 20)
        .unwrap();
    assert_eq!(corp_hits.len(), 1);
    assert_eq!(corp_hits[0].0, "corp-dc");
    assert_eq!(corp_hits[0].1.id_or_key, "ENG-1");
}

#[test]
fn delete_site_data_clears_board_sprints() {
    let storage = Storage::open_in_memory().unwrap();
    let shared = SprintSummary {
        origin_board_id: Some(1),
        ..make_sprint(10, 2, "Shared Sprint 10")
    };
    for site in ["acme-cloud", "corp-dc"] {
        storage
            .upsert_sprints_for_site(site, &[make_sprint(10, 1, "Sprint 10"), shared.clone()])
            .unwrap();
    }
    let links = |site: &str| -> i64 {
        let conn = storage.lock_conn().unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM board_sprints WHERE site_id = ?1",
            [site],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(links("acme-cloud"), 2);

    storage.delete_site_data("acme-cloud").unwrap();

    assert_eq!(links("acme-cloud"), 0);
    assert!(storage
        .list_sprints_for_site("acme-cloud", 1)
        .unwrap()
        .is_empty());
    assert!(storage
        .list_sprints_for_site("acme-cloud", 2)
        .unwrap()
        .is_empty());
    assert_eq!(links("corp-dc"), 2);
    assert_eq!(
        storage.list_sprints_for_site("corp-dc", 2).unwrap().len(),
        1
    );
}

#[test]
fn site_identity_round_trips_and_leaves_with_its_site() {
    let storage = Storage::open_in_memory().unwrap();
    let me = |id: &str| UserSummary {
        id: id.into(),
        display_name: format!("User {id}"),
        ..Default::default()
    };
    assert_eq!(storage.identity_for_site("acme").unwrap(), None);
    storage
        .save_identity_for_site("acme", &me("acct-1"))
        .unwrap();
    storage
        .save_identity_for_site("acme", &me("acct-2"))
        .unwrap();
    storage.save_identity_for_site("corp", &me("jdoe")).unwrap();
    assert_eq!(
        storage.identity_for_site("acme").unwrap(),
        Some(me("acct-2"))
    );

    storage.delete_site_data("acme").unwrap();
    assert_eq!(storage.identity_for_site("acme").unwrap(), None);
    assert_eq!(storage.identity_for_site("corp").unwrap(), Some(me("jdoe")));
}

fn create_legacy_v1_db(path: &Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "
        CREATE TABLE projects (
            key TEXT PRIMARY KEY,
            id TEXT NOT NULL,
            name TEXT NOT NULL,
            project_type TEXT NOT NULL,
            lead_name TEXT,
            avatar_url TEXT,
            pinned INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE boards (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            board_type TEXT NOT NULL,
            project_key TEXT,
            project_name TEXT,
            columns_json TEXT NOT NULL
        );
        CREATE TABLE sprints (
            id INTEGER PRIMARY KEY,
            board_id INTEGER NOT NULL,
            name TEXT NOT NULL,
            state TEXT NOT NULL,
            start_date TEXT,
            end_date TEXT,
            goal TEXT
        );
        CREATE TABLE issues (
            key TEXT PRIMARY KEY,
            id TEXT NOT NULL,
            project_key TEXT NOT NULL,
            board_id INTEGER,
            sprint_id INTEGER,
            summary TEXT NOT NULL,
            status_json TEXT NOT NULL,
            priority_json TEXT,
            issue_type_json TEXT NOT NULL,
            assignee_json TEXT,
            reporter_json TEXT,
            parent_key TEXT,
            parent_summary TEXT,
            labels_json TEXT NOT NULL,
            story_points REAL,
            sprint_name TEXT,
            comment_count INTEGER NOT NULL DEFAULT 0,
            attachment_count INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            web_url TEXT NOT NULL,
            description_markdown TEXT NOT NULL DEFAULT '',
            detail_json TEXT
        );
        CREATE TABLE saved_filters (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            jql TEXT NOT NULL,
            builtin INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE spaces (
            key TEXT PRIMARY KEY,
            id TEXT NOT NULL,
            name TEXT NOT NULL,
            space_type TEXT NOT NULL,
            homepage_id TEXT,
            description TEXT,
            web_url TEXT NOT NULL,
            pinned INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE pages (
            id TEXT PRIMARY KEY,
            space_id TEXT NOT NULL,
            space_key TEXT NOT NULL,
            parent_id TEXT,
            title TEXT NOT NULL,
            status TEXT NOT NULL,
            version_number INTEGER NOT NULL DEFAULT 1,
            author_name TEXT,
            updated_at TEXT NOT NULL,
            position INTEGER NOT NULL DEFAULT 0,
            has_children INTEGER NOT NULL DEFAULT 0,
            web_url TEXT NOT NULL,
            body_markdown TEXT NOT NULL DEFAULT '',
            detail_json TEXT
        );
        CREATE VIRTUAL TABLE issues_fts USING fts5(
            issue_key UNINDEXED,
            project_key,
            summary,
            description_text,
            labels_text,
            tokenize='trigram'
        );
        CREATE VIRTUAL TABLE pages_fts USING fts5(
            page_id UNINDEXED,
            space_key,
            title,
            body_text,
            tokenize='trigram'
        );
        ",
    )
    .unwrap();

    conn.execute(
        "INSERT INTO projects VALUES ('ENG', 'p1', 'Engineering', 'software', 'Alice', NULL, 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO boards VALUES (1, 'Eng Scrum', 'scrum', 'ENG', 'Engineering', '[]')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO sprints VALUES (10, 1, 'Sprint 10', 'active', '2026-11-01', '2026-11-14', 'Ship v2')",
        [],
    )
    .unwrap();
    let status_json = r#"{"id":"1","name":"In Progress","category":"inprogress"}"#;
    let type_json = r#"{"id":"10","name":"Task","subtask":false,"epic":false}"#;
    let issue_detail = IssueDetail {
        summary: IssueSummary {
            id: "i1".into(),
            key: "ENG-1".into(),
            project_key: "ENG".into(),
            summary: "Legacy v1 issue".into(),
            status: IssueStatus {
                id: "1".into(),
                name: "In Progress".into(),
                category: StatusCategory::InProgress,
            },
            issue_type: IssueType {
                id: "10".into(),
                name: "Task".into(),
                subtask: false,
                epic: false,
            },
            labels: vec!["legacy".into(), "배포".into()],
            story_points: Some(5.0),
            sprint_id: Some(10),
            sprint_name: Some("Sprint 10".into()),
            comment_count: 2,
            attachment_count: 1,
            created_at: "2026-11-01T00:00:00Z".into(),
            updated_at: "2026-11-15T12:00:00Z".into(),
            web_url: "https://legacy.atlassian.net/browse/ENG-1".into(),
            ..Default::default()
        },
        description_markdown: "무중단 배포 체크리스트".into(),
        ..Default::default()
    };
    let issue_detail_json = serde_json::to_string(&issue_detail).unwrap();
    conn.execute(
        "INSERT INTO issues VALUES (
            'ENG-1', 'i1', 'ENG', 1, 10, 'Legacy v1 issue', ?1, NULL, ?2,
            NULL, NULL, NULL, NULL, '[\"legacy\",\"배포\"]', 5.0, 'Sprint 10',
            2, 1, '2026-11-01T00:00:00Z', '2026-11-15T12:00:00Z',
            'https://legacy.atlassian.net/browse/ENG-1', '무중단 배포 체크리스트', ?3
        )",
        params![status_json, type_json, issue_detail_json],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO issues_fts VALUES ('ENG-1', 'ENG', 'Legacy v1 issue', '무중단 배포 체크리스트', 'legacy 배포')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO saved_filters VALUES ('custom_1', 'My Custom', 'project = ENG', 0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO spaces VALUES ('DOCS', 's1', 'Documentation', 'global', '100', 'Legacy docs', 'https://legacy.atlassian.net/wiki/spaces/DOCS', 1)",
        [],
    )
    .unwrap();
    let page_detail = PageDetail {
        summary: PageSummary {
            id: "100".into(),
            space_id: "s1".into(),
            space_key: "DOCS".into(),
            parent_id: None,
            title: "아키텍처 가이드".into(),
            status: "current".into(),
            version_number: 4,
            author_id: None,
            author_name: Some("Bob".into()),
            updated_at: "2026-11-15T13:00:00Z".into(),
            position: 1,
            has_children: None,
            web_url: "https://legacy.atlassian.net/wiki/spaces/DOCS/pages/100".into(),
        },
        body_markdown: "배포 절차 안내".into(),
        ..Default::default()
    };
    let page_detail_json = serde_json::to_string(&page_detail).unwrap();
    conn.execute(
        "INSERT INTO pages VALUES (
            '100', 's1', 'DOCS', NULL, '아키텍처 가이드', 'current', 4, 'Bob',
            '2026-11-15T13:00:00Z', 1, 0,
            'https://legacy.atlassian.net/wiki/spaces/DOCS/pages/100', '배포 절차 안내', ?1
        )",
        params![page_detail_json],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO pages_fts VALUES ('100', 'DOCS', '아키텍처 가이드', '배포 절차 안내')",
        [],
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
}

#[test]
fn cache_open_quarantines_a_corrupt_file_and_initializes_a_fresh_db() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("cache.db");
    let corrupted = [0u8; 4096];
    std::fs::write(&path, corrupted).unwrap();

    let storage = Storage::open(&path).unwrap();
    assert_eq!(storage.cache_counts().unwrap().issues, 0);
    let backups: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("cache.db.corrupt-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(std::fs::read(backups[0].path()).unwrap(), corrupted);
}

#[test]
fn cache_open_leaves_directory_in_place_on_non_corruption_error() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("cache.db");
    std::fs::create_dir(&path).unwrap();

    let Err(err) = Storage::open(&path) else {
        panic!("opening a directory as a database should fail");
    };
    assert!(!bitefoundry_sqlite::is_corruption_error(&err));
    assert!(path.is_dir());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn test_v1_to_v2_lossless_migration_on_file_db() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy_v1_cache.db");
    create_legacy_v1_db(&db_path);

    let storage = Storage::open(&db_path).unwrap();

    {
        let conn = storage.lock_conn().unwrap();
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert!(table_exists(&conn, "sites").unwrap());
        assert!(column_exists(&conn, "issues_fts", "site_id").unwrap());
        assert!(column_exists(&conn, "pages_fts", "site_id").unwrap());
    }

    let counts = storage.cache_counts_for_site(DEFAULT_SITE_ID).unwrap();
    assert_eq!(counts.projects, 1);
    assert_eq!(counts.boards, 1);
    assert_eq!(counts.issues, 1);
    assert_eq!(counts.spaces, 1);
    assert_eq!(counts.pages, 1);

    let projects = storage.list_projects_for_site(DEFAULT_SITE_ID).unwrap();
    assert_eq!(projects[0].key, "ENG");
    assert!(projects[0].pinned);

    let boards = storage
        .list_boards_for_site(DEFAULT_SITE_ID, Some("ENG"))
        .unwrap();
    assert_eq!(boards.len(), 1);
    assert_eq!(boards[0].id, 1);

    let sprints = storage.list_sprints_for_site(DEFAULT_SITE_ID, 1).unwrap();
    assert_eq!(sprints.len(), 1);
    assert_eq!(sprints[0].id, 10);

    let issues = storage
        .list_issues_for_site(DEFAULT_SITE_ID, Some("ENG"), 10)
        .unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].key, "ENG-1");
    assert_eq!(issues[0].summary, "Legacy v1 issue");

    let filters = storage
        .list_saved_filters_for_site(DEFAULT_SITE_ID)
        .unwrap();
    assert!(filters.iter().any(|f| f.id == "custom_1" && !f.builtin));
    assert!(filters.iter().any(|f| f.id == "my_open" && f.builtin));

    let spaces = storage.list_spaces_for_site(DEFAULT_SITE_ID).unwrap();
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0].key, "DOCS");
    assert!(spaces[0].pinned);

    let pages = storage
        .list_pages_for_site(DEFAULT_SITE_ID, Some("DOCS"), 10)
        .unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].id, "100");

    let migrated_issue_detail = storage
        .get_issue_detail_for_site(DEFAULT_SITE_ID, "ENG-1")
        .unwrap()
        .unwrap();
    assert_eq!(
        migrated_issue_detail.description_markdown,
        "무중단 배포 체크리스트"
    );
    let migrated_page_detail = storage
        .get_page_detail_for_site(DEFAULT_SITE_ID, "100")
        .unwrap()
        .unwrap();
    assert_eq!(migrated_page_detail.body_markdown, "배포 절차 안내");

    let fts_hits = storage
        .unified_search_scoped("체크리스트", Some(DEFAULT_SITE_ID), 10)
        .unwrap();
    assert_eq!(fts_hits.len(), 1);
    assert_eq!(fts_hits[0].0, DEFAULT_SITE_ID);
    assert_eq!(fts_hits[0].1.id_or_key, "ENG-1");

    let ko_hits = storage
        .unified_search_scoped("배포", Some(DEFAULT_SITE_ID), 10)
        .unwrap();
    assert_eq!(ko_hits.len(), 2);
    assert!(ko_hits.iter().all(|(sid, _)| sid == DEFAULT_SITE_ID));

    drop(storage);
    let reopened = Storage::open(&db_path).unwrap();
    assert_eq!(reopened.cache_counts().unwrap(), counts);
}

#[test]
fn shrink_memory_runs_on_file_and_memory_dbs() {
    let dir = tempdir().unwrap();
    let storage = Storage::open(&dir.path().join("cache.db")).unwrap();
    storage
        .upsert_projects_for_site(DEFAULT_SITE_ID, &[make_project("ENG", "Engineering")])
        .unwrap();
    storage.shrink_memory().unwrap();
    assert_eq!(storage.cache_counts().unwrap().projects, 1);
    Storage::open_in_memory().unwrap().shrink_memory().unwrap();
}
