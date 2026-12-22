use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    extract::Query,
    http::StatusCode as AxumStatus,
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::{
    atlassian::AtlassianClient,
    auth::{AuthManager, StoredCredentials},
    config::DeploymentKind,
    models::{OutgoingPage, PageUpdate},
};

use super::parse::parse_dc_page_summary;

async fn spawn_router(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn make_client(site_url: &str, conf_url: &str, deployment: DeploymentKind) -> AtlassianClient {
    let auth = AuthManager::with_credentials(
        "test",
        StoredCredentials::BearerPat {
            site_url: site_url.to_string(),
            token: "tok".into(),
            deployment,
        },
    );
    AtlassianClient::with_base_urls(site_url, conf_url, deployment, auth).unwrap()
}

#[test]
fn dc_page_summary_reads_children_page_expansion() {
    let has_children = |children: Value| {
        let mut val = json!({
            "id": "10",
            "title": "Space Home",
            "status": "current",
            "space": { "id": 1, "key": "ENG" },
            "version": { "number": 3 }
        });
        if !children.is_null() {
            val["children"] = children;
        }
        parse_dc_page_summary(&val, "https://wiki.example.com").has_children
    };

    // size > 0, or listed results (size omitted): has children.
    assert_eq!(
        has_children(json!({ "page": { "results": [], "start": 0, "limit": 0, "size": 4 } })),
        Some(true)
    );
    assert_eq!(
        has_children(json!({ "page": { "results": [{ "id": "11", "title": "Kid" }] } })),
        Some(true)
    );
    // Expanded and empty: confirmed leaf.
    assert_eq!(
        has_children(json!({ "page": { "results": [], "start": 0, "limit": 25, "size": 0 } })),
        Some(false)
    );
    // Not expanded: unknown.
    assert_eq!(has_children(Value::Null), None);
    assert_eq!(
        has_children(json!({ "attachment": { "results": [], "size": 0 } })),
        None
    );
    assert_eq!(
        has_children(json!({ "_expandable": { "page": "/rest/api/content/10/child/page" } })),
        None
    );
}

#[tokio::test]
async fn dc_tree_listings_expand_children_page_and_report_has_children() {
    let expands: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (roots_seen, kids_seen) = (expands.clone(), expands.clone());
    let app = Router::new()
        .route(
            "/rest/api/space/ENG/content/page",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let seen = roots_seen.clone();
                async move {
                    seen.lock()
                        .unwrap()
                        .push(q.get("expand").cloned().unwrap_or_default());
                    Json(json!({
                        "results": [
                            { "id": "1", "title": "Space Home", "space": { "key": "ENG" },
                              "children": { "page": { "results": [], "size": 3 } } },
                            { "id": "2", "title": "Archive", "space": { "key": "ENG" },
                              "children": { "page": { "results": [], "size": 0 } } }
                        ],
                        "size": 2,
                        "_links": {}
                    }))
                }
            }),
        )
        .route(
            "/rest/api/content/1/child/page",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let seen = kids_seen.clone();
                async move {
                    seen.lock()
                        .unwrap()
                        .push(q.get("expand").cloned().unwrap_or_default());
                    Json(json!({
                        "results": [
                            { "id": "3", "title": "Guide", "space": { "key": "ENG" },
                              "children": { "page": { "results": [{ "id": "5" }] } } },
                            { "id": "4", "title": "FAQ", "space": { "key": "ENG" },
                              "children": { "page": { "results": [], "size": 0 } } }
                        ],
                        "size": 2,
                        "_links": {}
                    }))
                }
            }),
        );
    let base_url = spawn_router(app).await;
    let dc = make_client(&base_url, &base_url, DeploymentKind::DataCenter);

    let roots = dc
        .list_space_root_pages_page("ENG", 50, None)
        .await
        .unwrap();
    assert_eq!(
        roots
            .items
            .iter()
            .map(|p| p.has_children)
            .collect::<Vec<_>>(),
        vec![Some(true), Some(false)]
    );
    let kids = dc.list_child_pages_page("1", 50, None).await.unwrap();
    assert_eq!(
        kids.items
            .iter()
            .map(|p| p.has_children)
            .collect::<Vec<_>>(),
        vec![Some(true), Some(false)]
    );
    assert!(kids
        .items
        .iter()
        .all(|p| p.parent_id.as_deref() == Some("1")));

    let expands = expands.lock().unwrap().clone();
    assert_eq!(expands.len(), 2, "{expands:?}");
    assert!(
        expands
            .iter()
            .all(|e| e.split(',').any(|part| part == "children.page")),
        "both DC tree listings must expand children.page: {expands:?}"
    );
}

#[tokio::test]
async fn test_confluence_cloud_v2_spaces_pages_crud_comments_and_cql() {
    let updated_version: Arc<Mutex<Option<i64>>> = Arc::new(Mutex::new(None));
    let uv = updated_version.clone();

    let app = Router::new()
        .route(
            "/wiki/api/v2/spaces",
            get(|| async {
                Json(json!({
                    "results": [{
                        "id": "999",
                        "key": "ENG",
                        "name": "Engineering",
                        "type": "global",
                        "homepageId": "100",
                        "_links": { "webui": "/spaces/ENG/overview" }
                    }]
                }))
            }),
        )
        .route(
            "/wiki/api/v2/spaces/999/pages",
            get(|| async {
                Json(json!({
                    "results": [
                        {
                            "id": "100",
                            "spaceId": "999",
                            "parentId": null,
                            "title": "Root Home",
                            "status": "current",
                            "version": { "number": 1, "createdAt": "2026-11-01T00:00:00Z" },
                            "_links": { "webui": "/spaces/ENG/pages/100/Root+Home" }
                        },
                        {
                            "id": "101",
                            "spaceId": "999",
                            "parentId": "100",
                            "title": "Child Filtered Out",
                            "status": "current",
                            "version": { "number": 1 }
                        }
                    ]
                }))
            }),
        )
        .route(
            "/wiki/api/v2/pages/100/children",
            get(|| async {
                Json(json!({
                    "results": [{
                        "id": "101",
                        "spaceId": "999",
                        "parentId": "100",
                        "title": "Child Page",
                        "status": "current",
                        "version": { "number": 2 }
                    }]
                }))
            }),
        )
        .route(
            "/wiki/api/v2/pages",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["spaceId"], "999");
                assert_eq!(body["body"]["representation"], "atlas_doc_format");
                Json(json!({ "id": "200" }))
            }),
        )
        .route(
            "/wiki/api/v2/pages/200",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                let fmt = q.get("body-format").map(String::as_str).unwrap_or("");
                if fmt == "atlas_doc_format" {
                    Json(json!({
                        "id": "200",
                        "spaceId": "999",
                        "title": "New Spec",
                        "status": "current",
                        "authorId": "creator",
                        "author": {"displayName": "Creator"},
                        "version": { "number": 3, "authorId": "712020:abcd-123456", "createdAt": "2026-11-15T12:00:00Z" },
                        "_links": { "webui": "/spaces/ENG/pages/200/New+Spec" },
                        "body": {
                            "atlas_doc_format": {
                                "value": "{\"type\":\"doc\",\"version\":1,\"content\":[]}"
                            }
                        }
                    }))
                } else {
                    Json(json!({ "id": "200", "body": { "storage": { "value": "<p>fallback</p>" } } }))
                }
            })
            .put(move |Json(body): Json<Value>| {
                let uv = uv.clone();
                async move {
                    *uv.lock().unwrap() = body["version"]["number"].as_i64();
                    Json(json!({ "id": "200" }))
                }
            })
            .delete(|| async { AxumStatus::NO_CONTENT }),
        )
        .route(
            "/wiki/api/v2/pages/200/labels",
            get(|| async { Json(json!({ "results": [{ "name": "architecture" }] })) }),
        )
        .route(
            "/wiki/api/v2/pages/200/attachments",
            get(|| async { Json(json!({ "results": [] })) }),
        )
        .route(
            "/wiki/api/v2/pages/200/footer-comments",
            get(|| async {
                Json(json!({
                    "results": [{
                        "id": "cm-1",
                        "version": { "authorId": "acc-1", "createdAt": "2026-11-15T12:01:00Z" },
                        "body": {
                            "atlas_doc_format": { "value": "{\"type\":\"doc\",\"version\":1,\"content\":[]}" }
                        }
                    }]
                }))
            }),
        )
        .route(
            "/wiki/api/v2/footer-comments",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["pageId"], "200");
                assert_eq!(body["body"]["representation"], "atlas_doc_format");
                Json(json!({
                    "id": "cm-2",
                    "version": { "authorId": "acc-1", "createdAt": "2026-11-15T12:02:00Z" },
                    "body": body["body"]
                }))
            }),
        )
        .route(
            "/wiki/rest/api/search",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                assert!(q.get("cql").unwrap().contains("Spec"));
                Json(json!({
                    "results": [{
                        "content": {
                            "id": "200",
                            "type": "page",
                            "title": "New Spec",
                            "space": { "key": "ENG" },
                            "version": { "number": 3 },
                            "_links": { "webui": "/spaces/ENG/pages/200/New+Spec" }
                        }
                    }]
                }))
            }),
        );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, "", DeploymentKind::Cloud);

    let spaces = client.list_spaces(25).await.unwrap();
    assert_eq!(spaces[0].id, "999");
    assert_eq!(spaces[0].key, "ENG");

    let roots = client.list_space_root_pages("ENG", 25).await.unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].id, "100");
    assert_eq!(roots[0].space_key, "ENG");

    let children = client.list_child_pages("100").await.unwrap();
    assert_eq!(children[0].id, "101");

    let created = client
        .create_page(&OutgoingPage {
            space_id_or_key: "ENG".into(),
            parent_id: Some("100".into()),
            title: "New Spec".into(),
            body_markdown: "# Hello".into(),
        })
        .await
        .unwrap();
    assert_eq!(created.summary.id, "200");
    assert_eq!(created.labels, vec!["architecture"]);
    assert_eq!(created.comments.len(), 1);
    let id = "712020:abcd-123456";
    assert_eq!(created.summary.author_id.as_deref(), Some(id));
    assert_eq!(created.summary.author_name, None);
    assert_eq!(created.comments[0].author_id.as_deref(), Some("acc-1"));
    assert_eq!(created.comments[0].author_name, "");

    let storage = crate::storage::Storage::open_in_memory().unwrap();
    let site = client.site_id();
    let mut legacy = created.clone();
    legacy.summary.author_id = None;
    legacy.summary.author_name = Some("712020:old-654321".into());
    assert_eq!(legacy.summary.author_label(), "Account …654321");
    storage.upsert_page_detail_for_site(site, &legacy).unwrap();
    let me = crate::models::UserSummary {
        id: id.into(),
        display_name: "Editor".into(),
        ..Default::default()
    };
    storage.save_identity_for_site("unrelated", &me).unwrap();
    let (other, _) = client
        .get_page_with_meta_in_cache("200", "unrelated", &storage)
        .await
        .unwrap();
    assert_eq!(other.summary.author_name, None);
    let refresh = || client.get_page_with_meta_in_cache("200", site, &storage);
    let (mut detail, meta) = refresh().await.unwrap();
    storage
        .upsert_page_detail_for_site_with_meta(site, &mut detail, meta)
        .unwrap();
    let cached = storage
        .get_page_detail_for_site(site, "200")
        .unwrap()
        .unwrap();
    assert_eq!(cached.summary.author_name, None);
    assert_eq!(cached.summary.author_id.as_deref(), Some(id));
    assert_eq!(cached.summary.author_label(), "Account …123456");
    storage.save_identity_for_site(site, &me).unwrap();
    let (detail, _) = refresh().await.unwrap();
    assert_eq!(detail.summary.author_label(), "Editor");
    assert_eq!(detail.comments[0].author_name, "");
    storage
        .save_identity_for_site(
            site,
            &crate::models::UserSummary {
                id: "acc-1".into(),
                display_name: "Commenter".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let cached = storage
        .get_page_detail_for_site(site, "200")
        .unwrap()
        .unwrap();
    assert_eq!(cached.comments[0].author_name, "Commenter");
    assert_eq!(cached.summary.author_name, None);

    let _updated = client
        .update_page(
            "200",
            &PageUpdate {
                title: "Updated Spec".into(),
                body_markdown: "Updated body".into(),
                prev_version: 3,
                version_message: Some("bump".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(*updated_version.lock().unwrap(), Some(4));

    let comment = client.add_page_comment("200", "LGTM").await.unwrap();
    assert_eq!(comment.id, "cm-2");

    let hits = client
        .search_confluence_cql("title ~ \"Spec\"", 10)
        .await
        .unwrap();
    assert_eq!(hits[0].id, "200");
    assert_eq!(hits[0].space_key, "ENG");

    client.delete_page("200").await.unwrap();
}

#[tokio::test]
async fn test_confluence_datacenter_v1_fallback() {
    let app = Router::new()
        .route(
            "/rest/api/space",
            get(|| async {
                Json(json!({
                    "results": [{
                        "key": "DC",
                        "name": "DC Space",
                        "type": "global",
                        "_links": { "webui": "/display/DC" }
                    }]
                }))
            }),
        )
        .route(
            "/rest/api/space/DC/content/page",
            get(|| async {
                Json(json!({
                    "results": [{
                        "id": "501",
                        "title": "DC Home",
                        "space": { "key": "DC" },
                        "version": { "number": 2, "when": "2026-11-10T00:00:00Z" },
                        "_links": { "webui": "/display/DC/DC+Home" }
                    }]
                }))
            }),
        )
        .route(
            "/rest/api/content/501",
            get(|| async {
                Json(json!({
                    "id": "501",
                    "title": "DC Home",
                    "space": { "key": "DC" },
                    "version": { "number": 2, "by": { "displayName": "Admin" }, "when": "2026-11-10T00:00:00Z" },
                    "ancestors": [{ "id": "500", "title": "Top" }],
                    "metadata": { "labels": { "results": [{ "name": "ops" }] } },
                    "children": { "attachment": { "results": [] } },
                    "body": { "storage": { "value": "<p>DC body</p>" } }
                }))
            })
            .put(|Json(body): Json<Value>| async move {
                assert_eq!(body["version"]["number"], 3);
                assert_eq!(body["body"]["storage"]["representation"], "storage");
                Json(json!({ "id": "501" }))
            }),
        )
        .route(
            "/rest/api/content/501/child/comment",
            get(|| async { Json(json!({ "results": [] })) }),
        )
        .route(
            "/rest/api/content/search",
            get(|| async {
                Json(json!({
                    "results": [{
                        "id": "501",
                        "title": "DC Home",
                        "space": { "key": "DC" },
                        "version": { "number": 2 }
                    }]
                }))
            }),
        );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, &base_url, DeploymentKind::DataCenter);

    let spaces = client.list_spaces(10).await.unwrap();
    assert_eq!(spaces[0].key, "DC");

    let roots = client.list_space_root_pages("DC", 10).await.unwrap();
    assert_eq!(roots[0].id, "501");

    let page = client.get_page("501").await.unwrap();
    assert_eq!(page.body_representation, "storage");
    assert_eq!(page.ancestors[0].id, "500");
    assert_eq!(page.labels, vec!["ops"]);

    let updated = client
        .update_page(
            "501",
            &PageUpdate {
                title: "DC Home v3".into(),
                body_markdown: "Updated".into(),
                prev_version: 2,
                version_message: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.summary.id, "501");

    let hits = client
        .search_confluence_cql("text ~ \"DC\"", 10)
        .await
        .unwrap();
    assert_eq!(hits[0].id, "501");
}

#[tokio::test]
async fn confluence_pages_follow_next_links_cloud_and_dc() {
    let app = Router::new()
        .route(
            "/wiki/api/v2/spaces/999/pages",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                if q.get("cursor").map(String::as_str) == Some("r2=") {
                    Json(json!({
                        "results": [
                            { "id": "203", "spaceId": "999", "parentId": null, "title": "Root 3", "status": "current", "version": { "number": 1 } }
                        ]
                    }))
                } else {
                    Json(json!({
                        "results": [
                            { "id": "201", "spaceId": "999", "parentId": null, "title": "Root 1", "status": "current", "version": { "number": 1 } },
                            { "id": "202", "spaceId": "999", "parentId": null, "title": "Root 2", "status": "current", "version": { "number": 1 } }
                        ],
                        "_links": { "next": "/wiki/api/v2/spaces/999/pages?depth=root&limit=2&cursor=r2%3D" }
                    }))
                }
            }),
        )
        .route(
            "/rest/api/space/ENG/content/page",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                let start = q
                    .get("start")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                if start == 0 {
                    Json(json!({
                        "results": [
                            { "id": "201", "title": "Root 1", "space": { "key": "ENG" }, "version": { "number": 1 } },
                            { "id": "202", "title": "Root 2", "space": { "key": "ENG" }, "version": { "number": 1 } }
                        ],
                        "_links": { "next": "/rest/api/space/ENG/content/page?depth=root&limit=2&start=2" }
                    }))
                } else {
                    Json(json!({
                        "results": [
                            { "id": "203", "title": "Root 3", "space": { "key": "ENG" }, "version": { "number": 1 } }
                        ]
                    }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/pages/100/children",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                if q.get("cursor").map(String::as_str) == Some("abc=") {
                    Json(json!({
                        "results": [
                            { "id": "103", "spaceId": "999", "parentId": "100", "title": "Child 3", "status": "current", "version": { "number": 1 } }
                        ]
                    }))
                } else {
                    Json(json!({
                        "results": [
                            { "id": "101", "spaceId": "999", "parentId": "100", "title": "Child 1", "status": "current", "version": { "number": 1 } },
                            { "id": "102", "spaceId": "999", "parentId": "100", "title": "Child 2", "status": "current", "version": { "number": 1 } }
                        ],
                        "_links": { "next": "/wiki/api/v2/pages/100/children?limit=2&cursor=abc%3D" }
                    }))
                }
            }),
        )
        .route(
            "/rest/api/content/100/child/page",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                let start = q
                    .get("start")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                if start == 0 {
                    Json(json!({
                        "results": [
                            { "id": "101", "title": "Child 1", "space": { "key": "ENG" }, "version": { "number": 1 } },
                            { "id": "102", "title": "Child 2", "space": { "key": "ENG" }, "version": { "number": 1 } }
                        ],
                        "_links": { "next": "/rest/api/content/100/child/page?limit=2&start=2" }
                    }))
                } else {
                    Json(json!({
                        "results": [
                            { "id": "103", "title": "Child 3", "space": { "key": "ENG" }, "version": { "number": 1 } }
                        ]
                    }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/spaces",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                match q.get("cursor").map(String::as_str) {
                    None => Json(json!({
                        "results": [{ "id": "1", "key": "S1", "name": "Space 1", "type": "global" }],
                        "_links": { "next": "/wiki/api/v2/spaces?limit=250&cursor=p2" }
                    })),
                    Some("p2") => Json(json!({
                        "results": [{ "id": "2", "key": "S2", "name": "Space 2", "type": "global" }],
                        "_links": { "next": "/wiki/api/v2/spaces?limit=250&cursor=p3" }
                    })),
                    _ => Json(json!({
                        "results": [{ "id": "3", "key": "S3", "name": "Space 3", "type": "global" }]
                    })),
                }
            }),
        )
        .route(
            "/rest/api/space",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                match q.get("start").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0) {
                    0 => Json(json!({
                        "results": [{ "id": "1", "key": "S1", "name": "Space 1", "type": "global" }],
                        "_links": { "next": "/rest/api/space?limit=250&start=1" }
                    })),
                    1 => Json(json!({
                        "results": [{ "id": "2", "key": "S2", "name": "Space 2", "type": "global" }],
                        "_links": { "next": "/rest/api/space?limit=250&start=2" }
                    })),
                    _ => Json(json!({
                        "results": [{ "id": "3", "key": "S3", "name": "Space 3", "type": "global" }]
                    })),
                }
            }),
        );

    let base_url = spawn_router(app).await;
    let cloud_client = make_client(
        &base_url,
        &format!("{base_url}/wiki"),
        DeploymentKind::Cloud,
    );
    let dc_client = make_client(&base_url, &base_url, DeploymentKind::DataCenter);

    let c1 = cloud_client
        .list_child_pages_page("100", 2, None)
        .await
        .unwrap();
    assert_eq!(c1.items.len(), 2);
    assert_eq!(c1.has_more, Some(true));
    assert_eq!(c1.next_cursor.as_deref(), Some("abc="));
    assert!(c1.items.iter().all(|p| p.has_children.is_none()));

    let c2 = cloud_client
        .list_child_pages_page("100", 2, c1.next_cursor.as_deref())
        .await
        .unwrap();
    assert_eq!(c2.items.len(), 1);
    assert_eq!(c2.items[0].id, "103");
    assert_eq!(c2.has_more, Some(false));
    assert_eq!(c2.next_cursor, None);

    let d1 = dc_client
        .list_child_pages_page("100", 2, None)
        .await
        .unwrap();
    assert_eq!(d1.items.len(), 2);
    assert_eq!(d1.has_more, Some(true));
    assert_eq!(d1.next_cursor.as_deref(), Some("2"));

    let d2 = dc_client
        .list_child_pages_page("100", 2, d1.next_cursor.as_deref())
        .await
        .unwrap();
    assert_eq!(d2.items.len(), 1);
    assert_eq!(d2.items[0].id, "103");
    assert_eq!(d2.has_more, Some(false));
    assert_eq!(d2.next_cursor, None);

    let cloud_spaces = cloud_client.list_all_spaces().await.unwrap();
    assert_eq!(
        cloud_spaces
            .iter()
            .map(|s| s.key.as_str())
            .collect::<Vec<_>>(),
        vec!["S1", "S2", "S3"]
    );
    let dc_spaces = dc_client.list_all_spaces().await.unwrap();
    assert_eq!(
        dc_spaces.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
        vec!["S1", "S2", "S3"]
    );

    let cr1 = cloud_client
        .list_space_root_pages_page("999", 2, None)
        .await
        .unwrap();
    assert_eq!(cr1.items.len(), 2);
    assert_eq!(cr1.has_more, Some(true));
    assert_eq!(cr1.next_cursor.as_deref(), Some("r2="));
    let cr2 = cloud_client
        .list_space_root_pages_page("999", 2, cr1.next_cursor.as_deref())
        .await
        .unwrap();
    assert_eq!(cr2.items.len(), 1);
    assert_eq!(cr2.items[0].id, "203");
    assert_eq!(cr2.has_more, Some(false));
    assert_eq!(cr2.next_cursor, None);

    let dr1 = dc_client
        .list_space_root_pages_page("ENG", 2, None)
        .await
        .unwrap();
    assert_eq!(dr1.items.len(), 2);
    assert_eq!(dr1.has_more, Some(true));
    assert_eq!(dr1.next_cursor.as_deref(), Some("2"));
    let dr2 = dc_client
        .list_space_root_pages_page("ENG", 2, dr1.next_cursor.as_deref())
        .await
        .unwrap();
    assert_eq!(dr2.items.len(), 1);
    assert_eq!(dr2.items[0].id, "203");
    assert_eq!(dr2.has_more, Some(false));
    assert_eq!(dr2.next_cursor, None);
}

#[tokio::test]
async fn cloud_space_key_resolution_follows_next_pages() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let space_requests = Arc::new(AtomicUsize::new(0));
    let sr = space_requests.clone();

    let app = Router::new()
        .route(
            "/wiki/api/v2/spaces",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let sr = sr.clone();
                async move {
                    sr.fetch_add(1, Ordering::SeqCst);
                    match q.get("cursor").map(String::as_str) {
                        None => Json(json!({
                            "results": [{ "id": "101", "key": "ENG", "name": "Engineering", "type": "global" }],
                            "_links": { "next": "/wiki/api/v2/spaces?limit=250&cursor=page2" }
                        })),
                        Some("page2") => Json(json!({
                            "results": [{ "id": "202", "key": "LATE", "name": "Late Space", "type": "global" }]
                        })),
                        _ => Json(json!({ "results": [] })),
                    }
                }
            }),
        )
        .route(
            "/wiki/api/v2/spaces/101/pages",
            get(|| async {
                Json(json!({
                    "results": [
                        { "id": "1001", "spaceId": "101", "parentId": null, "title": "Eng Home", "status": "current", "version": { "number": 1 } }
                    ]
                }))
            }),
        )
        .route(
            "/wiki/api/v2/spaces/202/pages",
            get(|| async {
                Json(json!({
                    "results": [
                        { "id": "2001", "spaceId": "202", "parentId": null, "title": "Late Home", "status": "current", "version": { "number": 1 } }
                    ]
                }))
            }),
        );

    let base_url = spawn_router(app).await;
    let wiki_url = format!("{base_url}/wiki");

    // Page-1 key resolves in exactly 1 spaces request.
    let eng_client = make_client(&base_url, &wiki_url, DeploymentKind::Cloud);
    let eng_pages = eng_client
        .list_space_root_pages_page("ENG", 50, None)
        .await
        .unwrap();
    assert_eq!(eng_pages.items.len(), 1);
    assert_eq!(eng_pages.items[0].id, "1001");
    assert_eq!(space_requests.load(Ordering::SeqCst), 1);

    // Page-2 key follows cursor and resolves successfully.
    space_requests.store(0, Ordering::SeqCst);
    let late_client = make_client(&base_url, &wiki_url, DeploymentKind::Cloud);
    let late_pages = late_client
        .list_space_root_pages_page("LATE", 50, None)
        .await
        .unwrap();
    assert_eq!(late_pages.items.len(), 1);
    assert_eq!(late_pages.items[0].id, "2001");
    assert_eq!(late_pages.items[0].space_key, "LATE");
    assert_eq!(space_requests.load(Ordering::SeqCst), 2);

    // Missing key returns the not-found error.
    let missing_err = late_client
        .list_space_root_pages_page("NOPE", 50, None)
        .await
        .unwrap_err();
    assert!(
        missing_err
            .to_string()
            .contains("Confluence space 'NOPE' not found."),
        "{missing_err}"
    );
}

#[tokio::test]
async fn cloud_fetch_page_loads_subresources_and_ancestor_titles_concurrently() {
    use std::time::Duration;
    use tokio::sync::Barrier;

    let sub_barrier = Arc::new(Barrier::new(4));
    let anc_barrier = Arc::new(Barrier::new(3));
    let b_labels = sub_barrier.clone();
    let b_atts = sub_barrier.clone();
    let b_comments = sub_barrier.clone();
    let b_ancs = sub_barrier.clone();
    let a10 = anc_barrier.clone();
    let a20 = anc_barrier.clone();
    let a30 = anc_barrier.clone();

    let app = Router::new()
        .route(
            "/wiki/api/v2/pages/500",
            get(|| async {
                Json(json!({
                    "id": "500",
                    "spaceId": "101",
                    "spaceKey": "ENG",
                    "parentId": "30",
                    "title": "Leaf",
                    "status": "current",
                    "version": { "number": 2 },
                    "body": {
                        "atlas_doc_format": {
                            "representation": "atlas_doc_format",
                            "value": "{\"type\":\"doc\",\"version\":1,\"content\":[{\"type\":\"paragraph\",\"content\":[{\"type\":\"text\",\"text\":\"Hello\"}]}]}"
                        }
                    }
                }))
            }),
        )
        .route(
            "/wiki/api/v2/pages/500/labels",
            get(move || {
                let b = b_labels.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "results": [{ "name": "runbook" }] }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/pages/500/attachments",
            get(move || {
                let b = b_atts.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "results": [] }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/pages/500/footer-comments",
            get(move || {
                let b = b_comments.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "results": [] }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/pages/500/ancestors",
            get(move || {
                let b = b_ancs.clone();
                async move {
                    b.wait().await;
                    Json(json!({
                        "results": [
                            { "id": "10", "type": "page" },
                            { "id": "20", "type": "page" },
                            { "id": "30", "type": "page" }
                        ]
                    }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/pages/10",
            get(move || {
                let b = a10.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "id": "10", "title": "Root" }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/pages/20",
            get(move || {
                let b = a20.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "id": "20", "title": "Middle" }))
                }
            }),
        )
        .route(
            "/wiki/api/v2/pages/30",
            get(move || {
                let b = a30.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "id": "30", "title": "Parent" }))
                }
            }),
        );

    let base_url = spawn_router(app).await;
    let client = make_client(
        &base_url,
        &format!("{base_url}/wiki"),
        DeploymentKind::Cloud,
    );
    let (detail, meta) =
        tokio::time::timeout(Duration::from_secs(3), client.get_page_with_meta("500"))
            .await
            .expect("Cloud fetch_page must overlap subresources and ancestor title fetches")
            .unwrap();
    assert!(meta.labels_ok && meta.attachments_ok && meta.comments_ok && meta.ancestors_ok);
    assert_eq!(detail.labels, vec!["runbook".to_string()]);
    let titles: Vec<&str> = detail.ancestors.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(titles, vec!["Root", "Middle", "Parent"]);
}

#[tokio::test]
async fn dc_fetch_page_loads_content_and_comments_concurrently() {
    use std::time::Duration;
    use tokio::sync::Barrier;

    let barrier = Arc::new(Barrier::new(2));
    let b1 = barrier.clone();
    let b2 = barrier.clone();
    let app = Router::new()
        .route(
            "/rest/api/content/701",
            get(move || {
                let b = b1.clone();
                async move {
                    b.wait().await;
                    Json(json!({
                        "id": "701",
                        "type": "page",
                        "title": "DC Page",
                        "space": { "id": 1, "key": "ENG" },
                        "version": { "number": 3 },
                        "body": { "storage": { "value": "<p>DC body</p>" } },
                        "metadata": { "labels": { "results": [] } },
                        "children": { "attachment": { "results": [] } }
                    }))
                }
            }),
        )
        .route(
            "/rest/api/content/701/child/comment",
            get(move || {
                let b = b2.clone();
                async move {
                    b.wait().await;
                    Json(json!({ "results": [] }))
                }
            }),
        );

    let base_url = spawn_router(app).await;
    let client = make_client(&base_url, &base_url, DeploymentKind::DataCenter);
    let (detail, meta) =
        tokio::time::timeout(Duration::from_secs(3), client.get_page_with_meta("701"))
            .await
            .expect("DC fetch_page must overlap content and comments requests")
            .unwrap();
    assert_eq!(detail.summary.title, "DC Page");
    assert!(meta.comments_ok);
}

#[test]
fn author_display_names_stay_with_their_version() {
    let dc = json!({"version":{"by":{"displayName":"DC user"}}});
    assert_eq!(
        parse_dc_page_summary(&dc, "").author_name.as_deref(),
        Some("DC user")
    );
    assert_eq!(
        super::parse::parse_confluence_comment(&dc, "1").author_name,
        "DC user"
    );
    let cloud = json!({"version":{"authorId":"editor","author":{"publicName":"Public"}}});
    assert_eq!(
        super::parse::parse_cloud_page_summary(&cloud, "")
            .author_name
            .as_deref(),
        Some("Public")
    );
}
