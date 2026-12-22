use std::sync::{Arc, Mutex};

use axum::{
    extract::Path as AxumPath,
    http::StatusCode as AxumStatus,
    routing::{get, post, put},
    Json, Router,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::{
    atlassian::AtlassianClient,
    auth::{AuthManager, StoredCredentials},
    config::DeploymentKind,
    models::{IssueUpdate, OutgoingIssue, StatusCategory},
};

async fn spawn_router(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn make_client(base_url: &str, deployment: DeploymentKind) -> AtlassianClient {
    let auth = AuthManager::with_credentials(
        "test",
        StoredCredentials::BearerPat {
            site_url: base_url.to_string(),
            token: "tok".into(),
            deployment,
        },
    );
    AtlassianClient::with_base_urls(base_url, "", deployment, auth).unwrap()
}

#[tokio::test]
async fn test_cloud_search_jql_uses_v3_search_jql_and_next_page_token() {
    let captured_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let cap = captured_bodies.clone();

    let app = Router::new()
        .route(
            "/rest/api/3/search/jql",
            post(move |Json(body): Json<Value>| {
                let cap = cap.clone();
                async move {
                    cap.lock().unwrap().push(body.clone());
                    let page = body.get("nextPageToken").and_then(|v| v.as_str());
                    if page.is_none() {
                        Json(json!({
                            "issues": [{
                                "id": "1001",
                                "key": "PROJ-1",
                                "fields": {
                                    "summary": "Cloud search v3",
                                    "status": { "id": "1", "name": "In Progress", "statusCategory": { "key": "indeterminate" } },
                                    "issuetype": { "id": "10", "name": "Task", "subtask": false },
                                    "labels": ["backend"],
                                    "customfield_10016": 3.0,
                                    "customfield_10020": [{ "id": 7, "name": "Sprint 7", "state": "active" }],
                                    "comment": { "total": 2 },
                                    "attachment": []
                                }
                            }],
                            "nextPageToken": "tok-page-2",
                            "total": 2
                        }))
                    } else {
                        Json(json!({
                            "issues": [{
                                "id": "1002",
                                "key": "PROJ-2",
                                "fields": {
                                    "summary": "Second page issue",
                                    "status": { "id": "3", "name": "Done", "statusCategory": { "key": "done" } },
                                    "issuetype": { "id": "10", "name": "Bug", "subtask": false }
                                }
                            }],
                            "total": 2
                        }))
                    }
                }
            }),
        )
        .route(
            "/rest/api/3/search",
            post(|| async { (AxumStatus::GONE, "410 Gone") }),
        );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, DeploymentKind::Cloud);

    let p1 = client
        .search_issues_jql("project = PROJ", 50, None, None)
        .await
        .unwrap();
    assert_eq!(p1.issues.len(), 1);
    assert_eq!(p1.issues[0].key, "PROJ-1");
    assert_eq!(p1.issues[0].status.category, StatusCategory::InProgress);
    assert_eq!(p1.issues[0].story_points, Some(3.0));
    assert_eq!(p1.issues[0].sprint_id, Some(7));
    assert_eq!(p1.next_page_token.as_deref(), Some("tok-page-2"));

    let p2 = client
        .search_issues_jql("project = PROJ", 50, p1.next_page_token.as_deref(), None)
        .await
        .unwrap();
    assert_eq!(p2.issues.len(), 1);
    assert_eq!(p2.issues[0].key, "PROJ-2");
    assert!(p2.next_page_token.is_none());

    let bodies = captured_bodies.lock().unwrap();
    assert!(bodies[0].get("nextPageToken").is_none());
    assert_eq!(bodies[1]["nextPageToken"], "tok-page-2");
}

#[tokio::test]
async fn test_datacenter_search_jql_uses_v2_search_and_start_at() {
    let app = Router::new().route(
        "/rest/api/2/search",
        post(|Json(body): Json<Value>| async move {
            let start_at = body["startAt"].as_u64().unwrap();
            if start_at == 0 {
                Json(json!({
                    "startAt": 0,
                    "maxResults": 1,
                    "total": 2,
                    "issues": [{
                        "id": "2001",
                        "key": "DC-1",
                        "fields": {
                            "summary": "DC Issue 1",
                            "status": { "id": "1", "name": "Open", "statusCategory": { "key": "new" } },
                            "issuetype": { "id": "3", "name": "Task", "subtask": false }
                        }
                    }]
                }))
            } else {
                Json(json!({
                    "startAt": 1,
                    "maxResults": 1,
                    "total": 2,
                    "issues": [{
                        "id": "2002",
                        "key": "DC-2",
                        "fields": {
                            "summary": "DC Issue 2",
                            "status": { "id": "3", "name": "Closed", "statusCategory": { "key": "done" } },
                            "issuetype": { "id": "3", "name": "Task", "subtask": false }
                        }
                    }]
                }))
            }
        }),
    );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, DeploymentKind::DataCenter);

    let p1 = client
        .search_issues_jql("project = DC", 1, None, Some(0))
        .await
        .unwrap();
    assert_eq!(p1.issues[0].key, "DC-1");
    assert_eq!(p1.next_start_at, Some(1));

    let p2 = client
        .search_issues_jql("project = DC", 1, None, p1.next_start_at)
        .await
        .unwrap();
    assert_eq!(p2.issues[0].key, "DC-2");
    assert!(p2.next_start_at.is_none());
}

#[tokio::test]
async fn test_issue_crud_transitions_assignee_and_remote_confluence_links() {
    let transition_called: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let comment_called: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let assigned_to: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));

    let tc = transition_called.clone();
    let cc = comment_called.clone();
    let at = assigned_to.clone();

    let app = Router::new()
        .route(
            "/rest/api/3/issue",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["fields"]["project"]["key"], "ENG");
                assert_eq!(body["fields"]["assignee"]["id"], "acc-9");
                Json(json!({ "id": "500", "key": "ENG-42" }))
            }),
        )
        .route(
            "/rest/api/3/issue/{key}",
            get(|AxumPath(key): AxumPath<String>| async move {
                Json(json!({
                    "id": "500",
                    "key": key,
                    "fields": {
                        "summary": "Spec issue",
                        "description": {
                            "type": "doc",
                            "version": 1,
                            "content": [{
                                "type": "paragraph",
                                "content": [{
                                    "type": "text",
                                    "text": "See https://acme.atlassian.net/wiki/spaces/ENG/pages/998877/Design"
                                }]
                            }]
                        },
                        "status": { "id": "1", "name": "To Do", "statusCategory": { "key": "new" } },
                        "issuetype": { "id": "1", "name": "Story", "subtask": false },
                        "fixVersions": [{ "name": "v1.0" }],
                        "components": [{ "name": "API" }],
                        "subtasks": [],
                        "issuelinks": [],
                        "attachment": [],
                        "comment": { "comments": [] }
                    }
                }))
            })
            .put(|AxumPath(key): AxumPath<String>, Json(_body): Json<Value>| async move {
                let _ = key;
                AxumStatus::NO_CONTENT
            })
            .delete(|AxumPath(_key): AxumPath<String>| async move { AxumStatus::NO_CONTENT }),
        )
        .route(
            "/rest/api/3/issue/{key}/remotelink",
            get(|| async {
                Json(json!([
                    {
                        "application": { "type": "com.atlassian.confluence" },
                        "object": {
                            "url": "https://acme.atlassian.net/wiki/spaces/ENG/pages/112233/Architecture",
                            "title": "Architecture Spec"
                        }
                    }
                ]))
            }),
        )
        .route(
            "/rest/api/3/issue/{key}/transitions",
            get(|| async {
                Json(json!({
                    "transitions": [
                        { "id": "11", "name": "Start Progress", "to": { "id": "3", "name": "In Progress", "statusCategory": { "key": "indeterminate" } } },
                        { "id": "21", "name": "Complete", "to": { "id": "5", "name": "Done", "statusCategory": { "key": "done" } } }
                    ]
                }))
            })
            .post(move |Json(body): Json<Value>| {
                let tc = tc.clone();
                async move {
                    tc.lock().unwrap().push(body);
                    AxumStatus::NO_CONTENT
                }
            }),
        )
        .route(
            "/rest/api/3/issue/{key}/comment",
            post(move |Json(body): Json<Value>| {
                let cc = cc.clone();
                async move {
                    cc.lock().unwrap().push(body["body"].to_string());
                    Json(json!({
                        "id": "c-1",
                        "author": { "accountId": "acc-1", "displayName": "Alice" },
                        "body": body["body"],
                        "created": "2026-11-15T10:00:00Z",
                        "updated": "2026-11-15T10:00:00Z"
                    }))
                }
            }),
        )
        .route(
            "/rest/api/3/issue/{key}/assignee",
            put(move |Json(body): Json<Value>| {
                let at = at.clone();
                async move {
                    *at.lock().unwrap() = Some(body);
                    AxumStatus::NO_CONTENT
                }
            }),
        )
        .route(
            "/rest/api/3/project/search",
            get(|| async { AxumStatus::NOT_FOUND }),
        )
        .route(
            "/rest/api/3/project",
            get(|| async {
                Json(json!([
                    { "id": "1", "key": "ENG", "name": "Engineering", "projectTypeKey": "software" }
                ]))
            }),
        )
        .route(
            "/rest/api/3/filter/favourite",
            get(|| async {
                Json(json!([
                    { "id": "99", "name": "My Bugs", "jql": "issuetype = Bug" }
                ]))
            }),
        );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, DeploymentKind::Cloud);

    let projects = client.list_projects().await.unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].key, "ENG");

    let created = client
        .create_issue(&OutgoingIssue {
            project_key: "ENG".into(),
            issue_type: "Story".into(),
            summary: "Spec issue".into(),
            description_markdown: "Hello".into(),
            priority: Some("High".into()),
            assignee_id: Some("acc-9".into()),
            labels: vec!["api".into()],
            parent_key: None,
        })
        .await
        .unwrap();
    assert_eq!(created.summary.key, "ENG-42");
    assert_eq!(created.fix_versions, vec!["v1.0"]);
    assert_eq!(created.components, vec!["API"]);
    assert!(created
        .linked_pages
        .iter()
        .any(|p| p.page_id == "112233" && p.title == "Architecture Spec"));
    assert!(created.linked_pages.iter().any(|p| p.page_id == "998877"));

    // Transition by status name ("done") + comment
    let by_name = client
        .transition_issue("ENG-42", "done", Some("Closing out"))
        .await
        .unwrap();
    assert_eq!(by_name.as_ref().map(|t| t.id.as_str()), Some("21"));
    assert_eq!(
        by_name.as_ref().map(|t| t.to_status.name.as_str()),
        Some("Done")
    );
    {
        let calls = transition_called.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["transition"]["id"], "21");
        let body = &calls[0]["update"]["comment"][0]["add"]["body"];
        assert_eq!(body["type"], "doc");
        assert_eq!(body["content"][0]["content"][0]["text"], "Closing out");
    }
    assert!(comment_called.lock().unwrap().is_empty());
    let by_id = client.transition_issue("ENG-42", "11", None).await.unwrap();
    assert!(by_id.is_none());
    assert_eq!(
        transition_called.lock().unwrap()[1],
        json!({"transition":{"id":"11"}})
    );
    assert!(comment_called.lock().unwrap().is_empty());

    client.assign_issue("ENG-42", Some("acc-77")).await.unwrap();
    assert_eq!(
        assigned_to.lock().unwrap().as_ref().unwrap()["accountId"],
        "acc-77"
    );
    client.assign_issue("ENG-42", None).await.unwrap();
    assert!(assigned_to.lock().unwrap().as_ref().unwrap()["accountId"].is_null());

    let updated = client
        .update_issue(
            "ENG-42",
            &IssueUpdate {
                summary: Some("Updated".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.summary.key, "ENG-42");

    let filters = client.list_favourite_filters().await.unwrap();
    assert_eq!(filters[0].name, "My Bugs");

    client.delete_issue("ENG-42").await.unwrap();
}

#[tokio::test]
async fn transition_issue_rejects_ambiguous_target_without_posting() {
    let posted: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let posted_c = posted.clone();

    let app = Router::new().route(
        "/rest/api/3/issue/KAN-10/transitions",
        get(|| async {
            Json(json!({
                "transitions": [
                    { "id": "41", "name": "Submit for Review", "to": { "id": "3", "name": "Review", "statusCategory": { "key": "indeterminate" } } },
                    { "id": "42", "name": "Fast-Track Review", "to": { "id": "3", "name": "Review", "statusCategory": { "key": "indeterminate" } } },
                    { "id": "51", "name": "Close", "to": { "id": "4", "name": "Done", "statusCategory": { "key": "done" } } }
                ]
            }))
        })
        .post(move |Json(body): Json<Value>| {
            let posted_c = posted_c.clone();
            async move {
                if let Some(id) = body.pointer("/transition/id").and_then(|v| v.as_str()) {
                    posted_c.lock().unwrap().push(id.to_string());
                }
                AxumStatus::NO_CONTENT
            }
        }),
    );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, DeploymentKind::Cloud);

    // Ambiguous target status name fails with CodedError and posts 0 times.
    let err = client
        .transition_issue("KAN-10", "Review", None)
        .await
        .unwrap_err();
    let payload = crate::atlassian::client::error_payload(&err);
    assert_eq!(payload["code"], "ambiguous_transition");
    assert_eq!(
        payload["message"],
        "Multiple transitions (2) match 'Review' on issue KAN-10. Specify a transition ID: [41] Submit for Review -> Review, [42] Fast-Track Review -> Review"
    );
    assert_eq!(
        payload["details"]["candidates"].as_array().unwrap().len(),
        2
    );
    assert_eq!(payload["details"]["candidates"][0]["id"], "41");
    assert_eq!(payload["details"]["candidates"][1]["id"], "42");
    assert!(posted.lock().unwrap().is_empty());

    // Numeric ID posts once without ambiguity.
    let by_id = client.transition_issue("KAN-10", "42", None).await.unwrap();
    assert!(by_id.is_none());
    assert_eq!(*posted.lock().unwrap(), vec!["42".to_string()]);

    // Unique transition/status name posts once and returns the selected transition.
    let by_name = client
        .transition_issue("KAN-10", "Done", None)
        .await
        .unwrap()
        .expect("name lookup returns selected transition");
    assert_eq!(by_name.id, "51");
    assert_eq!(by_name.to_status.name, "Done");
    assert_eq!(
        *posted.lock().unwrap(),
        vec!["42".to_string(), "51".to_string()]
    );
}

#[tokio::test]
async fn cloud_list_projects_follows_pages_until_is_last() {
    use axum::extract::Query;
    use std::collections::HashMap;

    let seen_queries: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let sq = seen_queries.clone();
    let all_projects: Vec<Value> = (1..=150)
        .map(|i| {
            json!({
                "id": format!("{i}"),
                "key": format!("P{i:03}"),
                "name": format!("Project {i:03}"),
                "projectTypeKey": "software"
            })
        })
        .collect();

    let app = Router::new().route(
        "/rest/api/3/project/search",
        get(move |Query(q): Query<HashMap<String, String>>| {
            let sq = sq.clone();
            let all_projects = all_projects.clone();
            async move {
                sq.lock().unwrap().push(q.get("startAt").cloned());
                let start: usize = q.get("startAt").and_then(|s| s.parse().ok()).unwrap_or(0);
                let max: usize = q
                    .get("maxResults")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(100);
                let slice: Vec<Value> =
                    all_projects.iter().skip(start).take(max).cloned().collect();
                let is_last = start + slice.len() >= all_projects.len();
                Json(json!({
                    "startAt": start,
                    "maxResults": max,
                    "total": all_projects.len(),
                    "isLast": is_last,
                    "values": slice
                }))
            }
        }),
    );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, DeploymentKind::Cloud);

    let projects = client.list_projects().await.unwrap();
    assert_eq!(projects.len(), 150);
    assert_eq!(projects[0].key, "P001");
    assert_eq!(projects[149].key, "P150");
    assert_eq!(
        *seen_queries.lock().unwrap(),
        vec![None, Some("100".to_string())]
    );
}

#[tokio::test]
async fn cloud_list_projects_stops_on_exact_page_and_repeated_page() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let exact_calls = Arc::new(AtomicUsize::new(0));
    let ec = exact_calls.clone();
    let page100: Vec<Value> = (1..=100)
        .map(|i| {
            json!({
                "id": format!("{i}"),
                "key": format!("EX{i:03}"),
                "name": format!("Exact {i:03}"),
                "projectTypeKey": "software"
            })
        })
        .collect();
    let p1 = page100.clone();
    let app_exact = Router::new().route(
        "/rest/api/3/project/search",
        get(move || {
            let ec = ec.clone();
            let p1 = p1.clone();
            async move {
                ec.fetch_add(1, Ordering::SeqCst);
                Json(json!({ "isLast": true, "values": p1 }))
            }
        }),
    );
    let base_exact = spawn_router(app_exact).await;
    let client_exact = make_client(&base_exact, DeploymentKind::Cloud);
    let projects_exact = client_exact.list_projects().await.unwrap();
    assert_eq!(projects_exact.len(), 100);
    assert_eq!(exact_calls.load(Ordering::SeqCst), 1);

    let repeat_calls = Arc::new(AtomicUsize::new(0));
    let rc = repeat_calls.clone();
    let app_repeat = Router::new().route(
        "/rest/api/3/project/search",
        get(move || {
            let rc = rc.clone();
            let page100 = page100.clone();
            async move {
                rc.fetch_add(1, Ordering::SeqCst);
                Json(json!({ "values": page100 }))
            }
        }),
    );
    let base_repeat = spawn_router(app_repeat).await;
    let client_repeat = make_client(&base_repeat, DeploymentKind::Cloud);
    let projects_repeat = client_repeat.list_projects().await.unwrap();
    assert_eq!(projects_repeat.len(), 100);
    assert_eq!(repeat_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn cloud_list_projects_error_on_second_page_returns_error() {
    use axum::extract::Query;
    use std::collections::HashMap;

    let page100: Vec<Value> = (1..=100)
        .map(|i| {
            json!({
                "id": format!("{i}"),
                "key": format!("ER{i:03}"),
                "name": format!("ErrProj {i:03}"),
                "projectTypeKey": "software"
            })
        })
        .collect();

    let app = Router::new().route(
        "/rest/api/3/project/search",
        get(move |Query(q): Query<HashMap<String, String>>| {
            let page100 = page100.clone();
            async move {
                if q.contains_key("startAt") {
                    (
                        AxumStatus::INTERNAL_SERVER_ERROR,
                        Json(json!({ "message": "second page failed" })),
                    )
                } else {
                    (
                        AxumStatus::OK,
                        Json(json!({ "isLast": false, "values": page100 })),
                    )
                }
            }
        }),
    );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, DeploymentKind::Cloud);
    assert!(client.list_projects().await.is_err());
}

#[tokio::test]
async fn get_issue_expands_names_and_extracts_nonempty_custom_fields() {
    use axum::extract::Query;
    use std::collections::HashMap;
    let app = Router::new()
        .route(
            "/rest/api/3/issue/ENG-55",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                let expand = q.get("expand").cloned().unwrap_or_default();
                assert!(
                    expand.contains("renderedFields") && expand.contains("names"),
                    "expected renderedFields,names in expand, got {expand}"
                );
                Json(json!({
                    "id": "55",
                    "key": "ENG-55",
                    "names": {
                        "customfield_10042": "Acceptance Criteria",
                        "customfield_10050": "Notes ADF",
                        "customfield_10060": "Empty Field"
                    },
                    "fields": {
                        "summary": "Custom field test",
                        "status": { "id": "1", "name": "In Progress", "statusCategory": { "key": "indeterminate" } },
                        "issuetype": { "id": "10", "name": "Story", "subtask": false },
                        "project": { "key": "ENG" },
                        "customfield_10016": 5.0,
                        "customfield_10020": [{ "id": 12, "name": "Sprint 12", "state": "active" }],
                        "customfield_10042": "1. Zero regressions\n2. Audit log emitted",
                        "customfield_10050": {
                            "type": "doc",
                            "version": 1,
                            "content": [
                                { "type": "paragraph", "content": [{ "type": "text", "text": "Verify rollback." }] }
                            ]
                        },
                        "customfield_10060": null,
                        "customfield_10061": "   "
                    }
                }))
            }),
        )
        .route(
            "/rest/api/3/issue/ENG-55/remotelink",
            get(|| async { Json(json!([])) }),
        );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, DeploymentKind::Cloud);
    let detail = client.get_issue("ENG-55").await.unwrap();

    assert_eq!(detail.summary.story_points, Some(5.0));
    assert_eq!(detail.summary.sprint_name.as_deref(), Some("Sprint 12"));
    assert!(!detail.custom_fields.contains_key("customfield_10016"));
    assert!(!detail.custom_fields.contains_key("customfield_10020"));
    assert!(!detail.custom_fields.contains_key("customfield_10060"));
    assert!(!detail.custom_fields.contains_key("customfield_10061"));

    let ac = detail.custom_fields.get("customfield_10042").unwrap();
    assert_eq!(ac.name.as_deref(), Some("Acceptance Criteria"));
    assert_eq!(ac.value, "1. Zero regressions\n2. Audit log emitted");
    assert!(ac.markdown.is_none());

    let adf = detail.custom_fields.get("customfield_10050").unwrap();
    assert_eq!(adf.name.as_deref(), Some("Notes ADF"));
    assert_eq!(adf.markdown.as_deref(), Some("Verify rollback."));
}

#[tokio::test]
async fn list_projects_cloud_remembers_project_search_fallback_per_client() {
    use axum::http::StatusCode;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let search_hits = Arc::new(AtomicUsize::new(0));
    let fallback_hits = Arc::new(AtomicUsize::new(0));
    let sh = search_hits.clone();
    let fh = fallback_hits.clone();
    let app = Router::new()
        .route(
            "/rest/api/3/project/search",
            get(move || {
                let sh = sh.clone();
                async move {
                    sh.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::NOT_FOUND, "not found")
                }
            }),
        )
        .route(
            "/rest/api/3/project",
            get(move || {
                let fh = fh.clone();
                async move {
                    fh.fetch_add(1, Ordering::SeqCst);
                    Json(json!([{ "id": "10000", "key": "PROJ", "name": "Main" }]))
                }
            }),
        );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, DeploymentKind::Cloud);
    let cloned = client.clone();

    let p1 = client.list_projects().await.unwrap();
    let p2 = cloned.list_projects().await.unwrap();
    assert_eq!(p1.len(), 1);
    assert_eq!(p2.len(), 1);
    assert_eq!(p1[0].key, "PROJ");
    assert_eq!(
        search_hits.load(Ordering::SeqCst),
        1,
        "second list_projects must skip failing /project/search"
    );
    assert_eq!(fallback_hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn get_issue_with_meta_fetches_issue_and_remotelink_concurrently() {
    use std::{sync::Arc, time::Duration};
    use tokio::sync::Barrier;

    let barrier = Arc::new(Barrier::new(2));
    let b1 = barrier.clone();
    let b2 = barrier.clone();
    let app = Router::new()
        .route(
            "/rest/api/3/issue/ENG-99",
            get(move || {
                let b = b1.clone();
                async move {
                    b.wait().await;
                    Json(json!({
                        "id": "99",
                        "key": "ENG-99",
                        "fields": {
                            "project": { "key": "ENG" },
                            "summary": "Parallel issue load",
                            "status": { "id": "1", "name": "To Do", "statusCategory": { "key": "new" } },
                            "issuetype": { "id": "10", "name": "Task", "subtask": false }
                        }
                    }))
                }
            }),
        )
        .route(
            "/rest/api/3/issue/ENG-99/remotelink",
            get(move || {
                let b = b2.clone();
                async move {
                    b.wait().await;
                    Json(json!([{
                        "application": { "type": "com.atlassian.confluence" },
                        "object": { "url": "https://acme.atlassian.net/wiki/spaces/ENG/pages/42", "title": "Spec" }
                    }]))
                }
            }),
        );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, DeploymentKind::Cloud);
    let (detail, meta) =
        tokio::time::timeout(Duration::from_secs(3), client.get_issue_with_meta("ENG-99"))
            .await
            .expect("get_issue_with_meta must overlap issue and remotelink requests")
            .unwrap();
    assert_eq!(detail.summary.key, "ENG-99");
    assert!(meta.remote_links_ok);
    assert_eq!(detail.linked_pages.len(), 1);
    assert_eq!(detail.linked_pages[0].page_id, "42");
}

#[tokio::test]
async fn data_center_transition_includes_wiki_comment() {
    let app = Router::new().route(
        "/rest/api/2/issue/{key}/transitions",
        post(|Json(body): Json<Value>| async move {
            assert_eq!(body["update"]["comment"][0]["add"]["body"], "*Done*");
            AxumStatus::NO_CONTENT
        }),
    );
    let base = spawn_router(app).await;
    make_client(&base, DeploymentKind::DataCenter)
        .transition_issue("ENG-42", "31", Some("**Done**"))
        .await
        .unwrap();
}
