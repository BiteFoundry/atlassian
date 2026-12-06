//! Unit and security integration tests for `serve`.

use std::sync::Arc;

use axum::{
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use bitefoundry_serve::{
    constant_time_eq, is_loopback_host_header, validate_bind_and_auth, ServeAuth, ServeConfigError,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use super::*;
use crate::{
    auth::AuthManager,
    config::DeploymentKind,
    models::{
        IssuePriority, IssueStatus, IssueSummary, IssueType, PageSummary, ProjectSummary,
        SpaceSummary, StatusCategory,
    },
};

async fn spawn_test_server(token: Option<String>) -> (String, Storage) {
    spawn_test_server_with(ServeOptions {
        token,
        ..ServeOptions::default()
    })
    .await
}

async fn spawn_test_server_with(opts: ServeOptions) -> (String, Storage) {
    let cfg = AppConfig {
        site_url: "https://acme.atlassian.net".to_string(),
        deployment: DeploymentKind::Cloud,
        ..AppConfig::default()
    };
    let auth = AuthManager::new("test");
    let client = AtlassianClient::new(cfg.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let router = build_router(cfg, client, storage.clone(), opts);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (format!("http://{addr}"), storage)
}

const EVIL_ORIGIN: &str = "https://evil.example";

#[test]
fn issue_patch_distinguishes_omitted_null_and_assignee_id() {
    for (input, expected) in [
        (json!({"summary": "new"}), None),
        (json!({"summary": "new", "assignee_id": null}), Some(None)),
        (
            json!({"summary": "new", "assignee_id": "account-01"}),
            Some(Some("account-01".to_owned())),
        ),
    ] {
        let patch: PatchIssueBody = serde_json::from_value(input).unwrap();
        assert_eq!(patch.update.summary.as_deref(), Some("new"));
        assert_eq!(patch.update.assignee_id, expected);
    }
}

#[tokio::test]
async fn cors_is_not_permissive_by_default() {
    let (base, _storage) = spawn_test_server(None).await;
    let res = reqwest::Client::new()
        .request(reqwest::Method::OPTIONS, format!("{base}/issues/ENG-1"))
        .header("Origin", EVIL_ORIGIN)
        .header("Access-Control-Request-Method", "DELETE")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert!(res.headers().get("access-control-allow-origin").is_none());
    assert!(res.headers().get("access-control-allow-methods").is_none());
}

#[tokio::test]
async fn cross_origin_and_sec_fetch_site_requests_are_refused_without_allowlist() {
    let (base, _storage) = spawn_test_server(None).await;
    let http = reqwest::Client::new();
    // The guard answers before any handler (and so before any Atlassian call) runs.
    let res = http
        .delete(format!("{base}/issues/ENG-1"))
        .header("Origin", EVIL_ORIGIN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert!(res.headers().get("access-control-allow-origin").is_none());
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["ok"], false);
    assert_eq!(body["error"]["code"], "forbidden_origin");

    // "Simple" requests never trigger a preflight, so they are refused here too.
    for origin in [EVIL_ORIGIN, "null"] {
        let res = http
            .post(format!("{base}/sync"))
            .header("Origin", origin)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body("a=b")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{origin}");
        let res = http
            .get(format!("{base}/health"))
            .header("Origin", origin)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{origin}");
    }

    // Sec-Fetch-Site: cross-site without an allowlisted Origin is also refused (CSRF guard).
    let res = http
        .post(format!("{base}/sync"))
        .header("Sec-Fetch-Site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "cross_site_forbidden");
}

#[tokio::test]
async fn allowlisted_origin_gets_cors_headers() {
    let allowed = "http://localhost:5173";
    let (base, _storage) = spawn_test_server_with(ServeOptions {
        cors_origins: vec![format!("{allowed}/")],
        ..ServeOptions::default()
    })
    .await;
    let http = reqwest::Client::new();

    let preflight = http
        .request(reqwest::Method::OPTIONS, format!("{base}/issues/ENG-1"))
        .header("Origin", allowed)
        .header("Access-Control-Request-Method", "DELETE")
        .header(
            "Access-Control-Request-Headers",
            "authorization,content-type",
        )
        .send()
        .await
        .unwrap();
    assert!(preflight.status().is_success(), "{}", preflight.status());
    assert_eq!(preflight.headers()["access-control-allow-origin"], allowed);
    let methods = preflight.headers()["access-control-allow-methods"]
        .to_str()
        .unwrap();
    assert!(
        methods.contains("DELETE") && methods.contains("PATCH"),
        "{methods}"
    );
    let headers = preflight.headers()["access-control-allow-headers"]
        .to_str()
        .unwrap()
        .to_ascii_lowercase();
    assert!(
        headers.contains("authorization") && headers.contains("content-type"),
        "{headers}"
    );

    let res = http
        .get(format!("{base}/health"))
        .header("Origin", allowed)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["access-control-allow-origin"], allowed);

    // Other origins stay refused and get no CORS headers.
    let res = http
        .get(format!("{base}/health"))
        .header("Origin", EVIL_ORIGIN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert!(res.headers().get("access-control-allow-origin").is_none());
}

#[tokio::test]
async fn request_without_origin_still_works() {
    let (base, _storage) = spawn_test_server(None).await;
    let http = reqwest::Client::new();
    let res = http.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get("access-control-allow-origin").is_none());
    let res = http
        .get(format!("{base}/issues?offline=true"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn rebinding_host_header_is_refused_on_loopback() {
    let (base, _storage) = spawn_test_server(None).await;
    let http = reqwest::Client::new();
    let res = http
        .get(format!("{base}/health"))
        .header(reqwest::header::HOST, "evil.example:8789")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["ok"], false);
    assert_eq!(body["error"]["code"], "forbidden_host");

    for host in ["localhost:8789", "127.0.0.1", "[::1]:8789"] {
        let res = http
            .get(format!("{base}/health"))
            .header(reqwest::header::HOST, host)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{host}");
    }
    assert!(!is_loopback_host_header("127.0.0.1.evil.example"));
    assert!(!is_loopback_host_header("localhost.evil.example:8789"));
    assert!(!is_loopback_host_header(""));
}

#[test]
fn bind_and_auth_policy_enforces_tokens_and_loopback_session_token() {
    // Non-loopback without token is refused.
    for open in ["0.0.0.0", "192.168.1.5", "::"] {
        let opts = ServeOptions {
            bind: open.to_string(),
            ..ServeOptions::default()
        };
        assert!(matches!(
            validate_bind_and_auth(&opts.to_shared()).unwrap_err(),
            ServeConfigError::NonLoopbackRequiresToken { .. }
        ));

        let keyless_open = ServeOptions {
            bind: open.to_string(),
            allow_keyless: true,
            ..ServeOptions::default()
        };
        assert!(matches!(
            validate_bind_and_auth(&keyless_open.to_shared()).unwrap_err(),
            ServeConfigError::NonLoopbackKeylessForbidden { .. }
        ));

        let blank_tok = ServeOptions {
            bind: open.to_string(),
            token: Some("  ".to_string()),
            ..ServeOptions::default()
        };
        assert!(validate_bind_and_auth(&blank_tok.to_shared()).is_err());

        let with_tok = ServeOptions {
            bind: open.to_string(),
            token: Some("secret".to_string()),
            ..ServeOptions::default()
        };
        let (_addr, auth) = validate_bind_and_auth(&with_tok.to_shared()).unwrap();
        assert_eq!(auth, ServeAuth::Token("secret".to_string()));
    }

    // Loopback default auto-generates a 64-hex-char session token (closing keyless drift).
    for loopback in ["127.0.0.1", "::1", "localhost"] {
        let opts = ServeOptions {
            bind: loopback.to_string(),
            ..ServeOptions::default()
        };
        let (_addr, auth) = validate_bind_and_auth(&opts.to_shared()).unwrap();
        assert!(
            auth.is_generated(),
            "expected generated token for {loopback}"
        );
        assert_eq!(auth.token().unwrap().len(), 64);

        let keyless = ServeOptions {
            bind: loopback.to_string(),
            allow_keyless: true,
            ..ServeOptions::default()
        };
        let (_addr, auth) = validate_bind_and_auth(&keyless.to_shared()).unwrap();
        assert_eq!(auth, ServeAuth::Keyless);
    }

    // Combining --token and --allow-keyless is rejected.
    let conflict = ServeOptions {
        token: Some("secret".to_string()),
        allow_keyless: true,
        ..ServeOptions::default()
    };
    assert_eq!(
        validate_bind_and_auth(&conflict.to_shared()).unwrap_err(),
        ServeConfigError::TokenAndKeylessConflict
    );
}

#[test]
fn cors_origin_values_are_exact_origins() {
    assert_eq!(
        normalize_cors_origin(" http://localhost:5173/ ").unwrap(),
        "http://localhost:5173"
    );
    assert_eq!(
        normalize_cors_origin("https://App.Example:443").unwrap(),
        "https://app.example"
    );
    let wildcard = normalize_cors_origin("*").unwrap_err().to_string();
    assert!(wildcard.contains("every website"), "{wildcard}");
    for bad in [
        "http://*.example.com",
        "localhost:5173",
        "http://localhost:5173/app",
        "null",
        "file:///x",
    ] {
        assert!(normalize_cors_origin(bad).is_err(), "{bad}");
    }
}

#[test]
fn bearer_token_comparison_is_exact() {
    assert!(constant_time_eq(b"secret-token", b"secret-token"));
    assert!(!constant_time_eq(b"secret-token", b"secret-tokeN"));
    assert!(!constant_time_eq(b"secret", b"secret-token"));
    assert!(!constant_time_eq(b"", b"x"));
    assert!(constant_time_eq(b"", b""));
}

#[tokio::test]
async fn health_is_public_and_protected_routes_require_bearer_token() {
    let (base, storage) = spawn_test_server(Some("secret-token".to_string())).await;
    let _ = storage.upsert_projects(&[ProjectSummary {
        id: "1".to_string(),
        key: "ENG".to_string(),
        name: "Engineering".to_string(),
        project_type: "software".to_string(),
        ..Default::default()
    }]);
    let http = reqwest::Client::new();

    // /health must succeed without Authorization header
    let res = http.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: HealthResponse = res.json().await.unwrap();
    assert!(body.ok);
    assert_eq!(body.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(body.deployment, "cloud");
    assert_eq!(body.site_url, "https://acme.atlassian.net");
    assert_eq!(body.confluence_url, "https://acme.atlassian.net/wiki");

    // Protected route without token -> 401 structured JSON error
    let res = http
        .get(format!("{base}/issues?offline=true"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let err: Value = res.json().await.unwrap();
    assert_eq!(err["ok"], false);
    assert_eq!(err["error"]["code"], "unauthorized");
    assert!(err["error"]["message"].as_str().is_some());

    // Protected route with wrong token -> 401
    let res = http
        .get(format!("{base}/issues?offline=true"))
        .bearer_auth("wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // Protected route with valid token -> 200
    let res = http
        .get(format!("{base}/issues?offline=true"))
        .bearer_auth("secret-token")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let data: Value = res.json().await.unwrap();
    assert!(data["issues"].is_array());
}

#[tokio::test]
async fn http_sync_site_all_runs_federated_sync() {
    let site = |id: &str| crate::config::SiteProfile {
        id: id.into(),
        name: id.into(),
        site_url: "http://127.0.0.1:9".into(),
        account_id: format!("http-sync-{id}-no-credentials"),
        ..Default::default()
    };
    let cfg = AppConfig {
        sites: vec![site("acme"), site("beta")],
        ..AppConfig::default()
    };
    let client = AtlassianClient::new(cfg.clone(), AuthManager::new("http-sync-test")).unwrap();
    let router = build_router(
        cfg,
        client,
        Storage::open_in_memory().unwrap(),
        ServeOptions::default(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    // No site is logged in, so every site fails fast; the shape tells which path ran.
    let body: Value = reqwest::Client::new()
        .post(format!("{base}/sync?site=all"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sites = body["sites"]
        .as_array()
        .unwrap_or_else(|| panic!("federated answer expected: {body}"));
    assert_eq!(sites.len(), 2, "{body}");
    assert!(body.get("site_id").is_none(), "{body}");
}

#[tokio::test]
async fn http_unknown_site_returns_400() {
    let (base, _storage) = spawn_test_server(None).await;
    let res = reqwest::Client::new()
        .get(format!("{base}/search?q=release&site=acmee"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert!(body.to_string().contains("unknown site 'acmee'"), "{body}");
}

#[tokio::test]
async fn http_write_with_site_all_is_rejected() {
    let (base, _storage) = spawn_test_server(None).await;
    let http = reqwest::Client::new();
    let res = http
        .post(format!("{base}/issues/ENG-1/comments?site=all"))
        .json(&json!({ "body_markdown": "hello" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body: Value = res.json().await.unwrap();
    assert!(
        body.to_string().contains("cannot be used for a write"),
        "{body}"
    );

    // Reads keep accepting "all" (federated cache search).
    let res = http
        .get(format!("{base}/search?q=release&site=all"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn validation_rejects_empty_bodies_and_bad_queries() {
    let (base, _storage) = spawn_test_server(None).await;
    let http = reqwest::Client::new();

    let res = http
        .post(format!("{base}/issues"))
        .json(&json!({ "project_key": "", "summary": "Title" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = http
        .patch(format!("{base}/issues/ENG-1"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = http
        .post(format!("{base}/issues/ENG-1/comments"))
        .json(&json!({ "body_markdown": "   " }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = http
        .post(format!("{base}/pages"))
        .json(&json!({ "space_id_or_key": "ENG", "title": "  " }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = http
        .put(format!("{base}/pages/123"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = http
        .get(format!("{base}/search?q=%20%20"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = http
        .get(format!("{base}/search?q=release&scope=invalid"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn offline_routes_and_search_work_against_sqlite() {
    let (base, storage) = spawn_test_server(None).await;
    storage
        .upsert_issues(&[IssueSummary {
            id: "100".to_string(),
            key: "ENG-42".to_string(),
            project_key: "ENG".to_string(),
            summary: "Fix Korean FTS5 search".to_string(),
            status: IssueStatus {
                id: "3".to_string(),
                name: "In Progress".to_string(),
                category: StatusCategory::InProgress,
            },
            priority: Some(IssuePriority {
                id: "2".to_string(),
                name: "High".to_string(),
            }),
            issue_type: IssueType {
                id: "10001".to_string(),
                name: "Bug".to_string(),
                subtask: false,
                epic: false,
            },
            web_url: "https://acme.atlassian.net/browse/ENG-42".to_string(),
            ..Default::default()
        }])
        .unwrap();
    storage
        .upsert_spaces(&[SpaceSummary {
            id: "sp-1".to_string(),
            key: "ENG".to_string(),
            name: "Engineering".to_string(),
            space_type: "global".to_string(),
            ..Default::default()
        }])
        .unwrap();
    storage
        .upsert_pages(&[PageSummary {
            id: "9001".to_string(),
            space_id: "sp-1".to_string(),
            space_key: "ENG".to_string(),
            title: "Architecture Spec".to_string(),
            status: "current".to_string(),
            version_number: 2,
            ..Default::default()
        }])
        .unwrap();

    let http = reqwest::Client::new();

    let res = http
        .get(format!("{base}/issues?offline=true"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let issues_json: Value = res.json().await.unwrap();
    assert_eq!(issues_json["issues"][0]["key"], "ENG-42");

    let res = http
        .get(format!("{base}/spaces/ENG/pages?offline=true"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let pages_json: Value = res.json().await.unwrap();
    assert_eq!(pages_json["pages"][0]["id"], "9001");

    let res = http
        .get(format!("{base}/search?q=Architecture&scope=all"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let search_json: Value = res.json().await.unwrap();
    assert_eq!(search_json["scope"], "all");
    assert_eq!(search_json["remote"], false);
    assert_eq!(search_json["hits"][0]["id_or_key"], "9001");

    let res = http
        .get(format!("{base}/search?q=FTS5&scope=jira"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let jira_search: Value = res.json().await.unwrap();
    assert_eq!(jira_search["hits"][0]["id_or_key"], "ENG-42");
}

#[tokio::test]
async fn remote_search_all_overlaps_jira_and_confluence_and_cached_comment_avoids_refetch() {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    use tokio::sync::Barrier;

    let search_barrier = Arc::new(Barrier::new(2));
    let b_jira = search_barrier.clone();
    let b_conf = search_barrier.clone();
    let issue_get_hits = Arc::new(AtomicUsize::new(0));
    let igh = issue_get_hits.clone();

    let upstream = Router::new()
        .route(
            "/rest/api/3/search/jql",
            post(move || {
                let b = b_jira.clone();
                async move {
                    b.wait().await;
                    Json(json!({
                        "issues": [{
                            "id": "42",
                            "key": "ENG-42",
                            "fields": {
                                "project": { "key": "ENG" },
                                "summary": "Deploy fix",
                                "status": { "id": "1", "name": "In Progress", "statusCategory": { "key": "indeterminate" } },
                                "issuetype": { "id": "10", "name": "Task", "subtask": false },
                                "updated": "2026-11-20T10:00:00.000+0000"
                            }
                        }]
                    }))
                }
            }),
        )
        .route(
            "/wiki/rest/api/search",
            get(move || {
                let b = b_conf.clone();
                async move {
                    b.wait().await;
                    Json(json!({
                        "results": [{
                            "content": {
                                "id": "9001",
                                "type": "page",
                                "title": "Deploy Runbook",
                                "space": { "key": "ENG" },
                                "version": { "number": 2, "when": "2026-11-20T11:00:00.000Z" }
                            }
                        }]
                    }))
                }
            }),
        )
        .route(
            "/rest/api/3/issue/ENG-42/comment",
            post(|| async {
                Json(json!({
                    "id": "cmt-9",
                    "author": { "accountId": "acc-1", "displayName": "Alice" },
                    "body": {
                        "type": "doc",
                        "version": 1,
                        "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "LGTM" }] }]
                    },
                    "created": "2026-11-20T12:00:00.000+0000"
                }))
            }),
        )
        .route(
            "/rest/api/3/issue/ENG-42",
            get(move || {
                let igh = igh.clone();
                async move {
                    igh.fetch_add(1, Ordering::SeqCst);
                    StatusCode::INTERNAL_SERVER_ERROR
                }
            }),
        );

    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_base = format!("http://{}", up_listener.local_addr().unwrap());
    let up_srv = tokio::spawn(async move {
        let _ = axum::serve(up_listener, upstream).await;
    });

    let cfg = AppConfig {
        site_url: up_base.clone(),
        confluence_url: format!("{up_base}/wiki"),
        ..AppConfig::default()
    };
    let auth = AuthManager::with_credentials(
        "serve-par",
        crate::auth::StoredCredentials::ApiToken {
            site_url: up_base.clone(),
            email: "alice@example.com".into(),
            api_token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let client = AtlassianClient::new(cfg.clone(), auth.clone()).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    // Pre-cache ENG-42 detail so posting a comment appends locally without extra GET.
    storage
        .upsert_issue_detail_for_site(
            "default",
            &crate::models::IssueDetail {
                summary: IssueSummary {
                    id: "42".into(),
                    key: "ENG-42".into(),
                    project_key: "ENG".into(),
                    summary: "Deploy fix".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap();

    let router = build_router(cfg, client, storage.clone(), ServeOptions::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let api_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let http = reqwest::Client::new();
    let search_res = tokio::time::timeout(
        Duration::from_secs(3),
        http.get(format!("{base}/search?q=Deploy&scope=all&remote=true"))
            .send(),
    )
    .await
    .expect("remote search scope=all must overlap Jira and Confluence requests")
    .unwrap();
    assert_eq!(search_res.status(), StatusCode::OK);
    let body: Value = search_res.json().await.unwrap();
    assert_eq!(body["hits"].as_array().unwrap().len(), 2);

    let cmt_res = http
        .post(format!("{base}/issues/ENG-42/comments"))
        .json(&json!({ "body_markdown": "LGTM" }))
        .send()
        .await
        .unwrap();
    assert_eq!(cmt_res.status(), StatusCode::OK);
    assert_eq!(
        issue_get_hits.load(Ordering::SeqCst),
        0,
        "commenting on a cached issue must append to SQLite without refetching full issue"
    );
    let cached = storage
        .get_issue_detail_for_site("default", "ENG-42")
        .unwrap()
        .unwrap();
    assert_eq!(cached.comments.len(), 1);
    assert_eq!(cached.comments[0].id, "cmt-9");

    api_srv.abort();
    up_srv.abort();
}

#[tokio::test]
async fn http_mcp_requires_auth_is_read_only_by_default_and_omits_host_file_tools() {
    const HOST_FILE_TOOLS: [&str; 3] = [
        "download_attachment",
        "upload_jira_attachment",
        "upload_confluence_attachment",
    ];
    async fn rpc(
        base: &str,
        token: Option<&str>,
        method: &str,
        params: Value,
    ) -> (StatusCode, Value) {
        let mut req = reqwest::Client::new()
            .post(format!("{base}/mcp"))
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }));
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        let res = req.send().await.unwrap();
        let status = res.status();
        (status, res.json().await.unwrap_or(Value::Null))
    }
    async fn tool_names(base: &str) -> Vec<String> {
        let (status, body) = rpc(base, Some("secret"), "tools/list", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("tools/list: {body}"))
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_string))
            .collect()
    }

    let (base, _storage) = spawn_test_server(Some("secret".into())).await;
    let (status, _) = rpc(&base, None, "tools/list", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, init) = rpc(
        &base,
        Some("secret"),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "serve-test", "version": "0" }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{init}");
    assert_eq!(init["result"]["serverInfo"]["name"], "atlassian", "{init}");
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("read-only mode"), "{init}");
    assert!(!instructions.contains("--read-only"), "{init}");

    let read_only = tool_names(&base).await;
    assert!(
        read_only.iter().any(|name| name == "list_sites"),
        "{read_only:?}"
    );
    assert!(
        !read_only.iter().any(|name| name == "update_jira_issue"),
        "{read_only:?}"
    );
    let (_, blocked) = rpc(
        &base,
        Some("secret"),
        "tools/call",
        json!({ "name": "update_jira_issue", "arguments": { "key": "ENG-1", "summary": "x" } }),
    )
    .await;
    assert_eq!(blocked["result"]["isError"], true, "{blocked}");
    let reason = blocked["result"]["content"][0]["text"].as_str().unwrap();
    assert!(reason.contains("read-only"), "{blocked}");
    assert!(reason.contains("--mcp-allow-write"), "{blocked}");
    assert!(!reason.contains("--read-only"), "{blocked}");

    let (write_base, _storage) = spawn_test_server_with(ServeOptions {
        token: Some("secret".into()),
        mcp_allow_write: true,
        ..ServeOptions::default()
    })
    .await;
    let writable = tool_names(&write_base).await;
    assert!(
        writable.iter().any(|name| name == "update_jira_issue"),
        "{writable:?}"
    );
    for name in HOST_FILE_TOOLS {
        assert!(
            !read_only
                .iter()
                .chain(&writable)
                .any(|listed| listed == name),
            "{name} must stay stdio-only"
        );
        let (_, call) = rpc(
            &write_base,
            Some("secret"),
            "tools/call",
            json!({ "name": name, "arguments": {} }),
        )
        .await;
        assert!(
            call["error"].is_object(),
            "{name} must be unknown over HTTP: {call}"
        );
    }
}

#[tokio::test]
async fn jira_stale_expected_updated_writes_nothing_over_http_and_mcp() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    const UPDATED: &str = "2026-12-01T10:00:00.000+0000";
    let puts = Arc::new(AtomicUsize::new(0));
    let put_hits = puts.clone();
    let upstream = Router::new().route(
        "/rest/api/3/issue/ENG-7",
        get(|| async {
            Json(json!({
                "id": "10007",
                "key": "ENG-7",
                "fields": {
                    "summary": "Old",
                    "updated": UPDATED,
                    "status": { "id": "1", "name": "To Do", "statusCategory": { "key": "new" } },
                    "issuetype": { "id": "1", "name": "Task", "subtask": false },
                    "project": { "key": "ENG" }
                }
            }))
        })
        .put(move || {
            let puts = put_hits.clone();
            async move {
                puts.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT
            }
        }),
    );
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_base = format!("http://{}", up_listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(up_listener, upstream).await;
    });

    let cfg = AppConfig {
        site_url: up_base.clone(),
        deployment: DeploymentKind::Cloud,
        ..AppConfig::default()
    };
    let auth = AuthManager::with_credentials(
        "serve-preflight",
        crate::auth::StoredCredentials::ApiToken {
            site_url: up_base,
            email: "alice@example.com".into(),
            api_token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let client = AtlassianClient::new(cfg.clone(), auth).unwrap();
    let router = build_router(
        cfg,
        client,
        Storage::open_in_memory().unwrap(),
        ServeOptions {
            mcp_allow_write: true,
            ..ServeOptions::default()
        },
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let http = reqwest::Client::new();
    let stale = json!({ "summary": "New", "expected_updated": "2026-11-30T09:00:00.000+0000" });
    let res = http
        .patch(format!("{base}/issues/ENG-7"))
        .json(&stale)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);

    let mut arguments = stale.clone();
    arguments["key"] = json!("ENG-7");
    let call: Value = http
        .post(format!("{base}/mcp"))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "update_jira_issue", "arguments": arguments }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(call["result"]["isError"], true, "{call}");
    assert!(
        call.to_string().contains("changed since it was read"),
        "{call}"
    );
    assert_eq!(
        puts.load(Ordering::SeqCst),
        0,
        "a stale expected_updated must not write"
    );

    let res = http
        .patch(format!("{base}/issues/ENG-7"))
        .json(&json!({ "summary": "New", "expected_updated": UPDATED }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(puts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn http_page_dry_run_previews_section_replacement_without_writing() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let puts = Arc::new(AtomicUsize::new(0));
    let put_hits = puts.clone();
    let adf = json!({ "type": "doc", "version": 1, "content": [
        { "type": "heading", "attrs": { "level": 2 }, "content": [{ "type": "text", "text": "Status" }] },
        { "type": "paragraph", "content": [{ "type": "text", "text": "old" }] }
    ]})
    .to_string();
    let empty = || async { Json(json!({ "results": [] })) };
    let upstream = Router::new()
        .route(
            "/wiki/api/v2/pages/200",
            get(move || {
                let adf = adf.clone();
                async move {
                    Json(json!({
                        "id": "200",
                        "spaceId": "999",
                        "title": "Spec",
                        "status": "current",
                        "version": { "number": 3, "createdAt": "2026-11-15T12:00:00Z" },
                        "_links": { "webui": "/spaces/ENG/pages/200/Spec" },
                        "body": { "atlas_doc_format": { "value": adf } }
                    }))
                }
            })
            .put(move || {
                let puts = put_hits.clone();
                async move {
                    puts.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "id": "200" }))
                }
            }),
        )
        .route("/wiki/api/v2/pages/200/labels", get(empty))
        .route("/wiki/api/v2/pages/200/attachments", get(empty))
        .route("/wiki/api/v2/pages/200/footer-comments", get(empty));
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_base = format!("http://{}", up_listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(up_listener, upstream).await;
    });

    let cfg = AppConfig {
        site_url: up_base.clone(),
        confluence_url: format!("{up_base}/wiki"),
        deployment: DeploymentKind::Cloud,
        ..AppConfig::default()
    };
    let auth = AuthManager::with_credentials(
        "serve-page-dry-run",
        crate::auth::StoredCredentials::ApiToken {
            site_url: up_base,
            email: "alice@example.com".into(),
            api_token: "tok".into(),
            deployment: DeploymentKind::Cloud,
        },
    );
    let client = AtlassianClient::new(cfg.clone(), auth).unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let router = build_router(cfg, client, storage.clone(), ServeOptions::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let res = reqwest::Client::new()
        .put(format!("{base}/pages/200"))
        .json(&json!({
            "replace_section": { "heading": "Status", "markdown": "new" },
            "prev_version": 3,
            "dry_run": true
        }))
        .send()
        .await
        .unwrap();
    let status = res.status();
    let body: Value = res.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["dry_run"], true, "{body}");
    assert!(
        body["preview"].to_string().contains(r#""text":"new""#),
        "{body}"
    );
    assert_eq!(
        puts.load(Ordering::SeqCst),
        0,
        "dry_run must not PUT the page"
    );
    assert_eq!(
        storage.cache_counts().unwrap().pages,
        0,
        "dry_run must not cache the page"
    );
}
