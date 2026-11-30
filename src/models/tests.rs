use super::confluence::PAGE_COMPACT_OMITTED_FIELDS;
use super::jira::ISSUE_COMPACT_OMITTED_FIELDS;
use super::*;
use crate::config::DeploymentKind;

#[test]
fn site_scope_matching_and_serde() {
    assert_eq!(SiteScope::from_optional(None), SiteScope::All);
    assert_eq!(SiteScope::from_optional(Some("  ")), SiteScope::All);
    assert_eq!(SiteScope::from_optional(Some("all")), SiteScope::All);
    assert_eq!(
        SiteScope::from_optional(Some("acme")),
        SiteScope::Only("acme".into())
    );

    assert!(SiteScope::All.is_all());
    assert!(SiteScope::All.matches("any-site"));
    assert_eq!(SiteScope::All.site_id(), None);

    let only = SiteScope::Only("acme".into());
    assert!(!only.is_all());
    assert_eq!(only.site_id(), Some("acme"));
    assert!(only.matches("ACME"));
    assert!(!only.matches("corp-dc"));

    let json = serde_json::to_string(&only).unwrap();
    let decoded: SiteScope = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, only);
}

#[test]
fn federated_wrappers_flatten_site_metadata_cleanly() {
    let status = SiteStatusSummary {
        site_id: "acme".into(),
        name: "Acme Cloud".into(),
        site_url: "https://acme.atlassian.net".into(),
        deployment: DeploymentKind::Cloud,
        auth_kind: "cloud_oauth".into(),
        enabled: true,
        last_synced_at: Some("2026-11-19T14:00:00Z".into()),
        last_error: None,
        issue_count: 12,
        page_count: 5,
    };
    let status_json = serde_json::to_string(&status).unwrap();
    let status_back: SiteStatusSummary = serde_json::from_str(&status_json).unwrap();
    assert_eq!(status_back, status);

    let hit = FederatedSearchHit::new(
        "acme",
        Some("Acme Cloud".into()),
        UnifiedSearchHit {
            kind: SearchHitKind::JiraIssue,
            id_or_key: "ENG-1".into(),
            container: "ENG".into(),
            title: "Multi-site search".into(),
            snippet: "...search...".into(),
            status_or_version: "In Progress".into(),
            updated_at: "2026-11-19T14:00:00Z".into(),
            web_url: "https://acme.atlassian.net/browse/ENG-1".into(),
        },
    );
    let val = serde_json::to_value(&hit).unwrap();
    assert_eq!(val["site_id"], "acme");
    assert_eq!(val["site_name"], "Acme Cloud");
    assert_eq!(val["id_or_key"], "ENG-1");
    let roundtrip: FederatedSearchHit = serde_json::from_value(val).unwrap();
    assert_eq!(roundtrip, hit);
}

#[test]
fn slice_page_boundaries() {
    let p0 = slice_page(Vec::<usize>::new(), 0, 50);
    assert_eq!(p0.items.len(), 0);
    assert_eq!(p0.has_more, Some(false));
    assert_eq!(p0.next_cursor, None);

    let p50 = slice_page((0..50).collect(), 0, 50);
    assert_eq!(p50.items.len(), 50);
    assert_eq!(p50.has_more, Some(false));
    assert_eq!(p50.next_cursor, None);

    let p51_first = slice_page((0..51).collect(), 0, 50);
    assert_eq!(p51_first.items.len(), 50);
    assert_eq!(p51_first.has_more, Some(true));
    assert_eq!(p51_first.next_cursor.as_deref(), Some("50"));

    let p51_second = slice_page((0..51).collect(), 50, 50);
    assert_eq!(p51_second.items, vec![50]);
    assert_eq!(p51_second.has_more, Some(false));
    assert_eq!(p51_second.next_cursor, None);

    let past_end = slice_page((0..10).collect(), 99, 50);
    assert!(past_end.items.is_empty());
    assert_eq!(past_end.has_more, Some(false));
    assert_eq!(past_end.next_cursor, None);
}

#[test]
fn parse_offset_cursor_accepts_blank_and_rejects_text() {
    assert_eq!(parse_offset_cursor(None), Ok(0));
    assert_eq!(parse_offset_cursor(Some("   ")), Ok(0));
    assert_eq!(parse_offset_cursor(Some("100")), Ok(100));
    assert_eq!(
        parse_offset_cursor(Some("abc")),
        Err(OFFSET_CURSOR_ERROR.to_string())
    );
    assert_eq!(
        parse_offset_cursor(Some("-1")),
        Err(OFFSET_CURSOR_ERROR.to_string())
    );
}

#[test]
fn compact_output_counts_and_unknowns() {
    let comments = (0..20)
        .map(|i| IssueComment {
            id: format!("c{i}"),
            ..Default::default()
        })
        .collect();
    let issue = IssueDetail {
        summary: IssueSummary {
            key: "ENG-42".into(),
            summary: "Rollout".into(),
            comment_count: 25,
            labels: vec!["ops".into(), "canary".into()],
            ..Default::default()
        },
        description_markdown: "Steps".into(),
        attachments: vec![AttachmentItem::default(), AttachmentItem::default()],
        comments,
        incomplete: vec!["linked_pages".into(), "comments".into()],
        ..Default::default()
    };

    let compact = issue.compact_output("h");
    let obj = compact.as_object().unwrap();
    assert_eq!(obj.len(), 6);
    assert_eq!(compact["hint"], "h");
    assert_eq!(compact["omitted"]["comments"], 25);
    assert_eq!(compact["omitted"]["attachments"], 2);
    assert_eq!(compact["omitted"]["labels"], 2);
    assert!(compact["omitted"]["linked_pages"].is_null());
    assert_eq!(
        compact["omitted"]["fields"],
        serde_json::json!(ISSUE_COMPACT_OMITTED_FIELDS)
    );
    let full = issue.output(false);
    assert_eq!(
        full["incomplete"],
        serde_json::json!(["linked_pages", "comments"])
    );

    let clean_issue = IssueDetail {
        incomplete: Vec::new(),
        ..issue
    };
    assert!(clean_issue.output(false).get("incomplete").is_none());

    let page = PageDetail {
        summary: PageSummary {
            id: "701".into(),
            title: "Plan".into(),
            space_id: "77".into(),
            space_key: "ENG".into(),
            version_number: 7,
            ..Default::default()
        },
        body_markdown: "# Plan".into(),
        ancestors: vec![PageAncestor {
            id: "700".into(),
            title: "Root".into(),
        }],
        toc: vec![TocEntry {
            level: 1,
            text: "Plan".into(),
            line_hint: 1,
        }],
        incomplete: vec!["labels".into()],
        ..Default::default()
    };

    let page_compact = page.compact_output("h");
    let pobj = page_compact.as_object().unwrap();
    assert_eq!(pobj.len(), 8);
    assert_eq!(page_compact["hint"], "h");
    assert!(page_compact["omitted"]["labels"].is_null());
    assert_eq!(page_compact["omitted"]["comments"], 0);
    assert_eq!(page_compact["omitted"]["ancestors"], 1);
    assert_eq!(page_compact["omitted"]["toc"], 1);
    assert_eq!(page_compact["omitted"]["linked_issue_keys"], 0);
    assert_eq!(
        page_compact["omitted"]["fields"],
        serde_json::json!(PAGE_COMPACT_OMITTED_FIELDS)
    );
    assert_eq!(
        page.output(false)["incomplete"],
        serde_json::json!(["labels"])
    );

    let clean_page = PageDetail {
        incomplete: Vec::new(),
        ..page
    };
    assert!(clean_page.output(false).get("incomplete").is_none());
}

#[test]
fn compact_surfaces_custom_fields_and_projected_output_fetches_by_id_or_name() {
    let mut custom_fields = std::collections::BTreeMap::new();
    custom_fields.insert(
        "customfield_10042".to_string(),
        IssueCustomField {
            name: Some("Acceptance Criteria".to_string()),
            value: serde_json::json!("- Must return 200 OK\n- Must log audit event"),
            markdown: None,
        },
    );
    custom_fields.insert(
        "customfield_10099".to_string(),
        IssueCustomField {
            name: None,
            value: serde_json::json!("Tier-1"),
            markdown: None,
        },
    );

    let issue = IssueDetail {
        summary: IssueSummary {
            key: "ENG-99".into(),
            summary: "Ship AC projection".into(),
            assignee: Some(UserSummary {
                id: "u1".into(),
                display_name: "Elena Park".into(),
                ..Default::default()
            }),
            ..Default::default()
        },
        description_markdown: "Main body".into(),
        comments: vec![IssueComment {
            id: "c1".into(),
            body_markdown: "Looks good".into(),
            ..Default::default()
        }],
        incomplete: vec!["linked_pages".into()],
        custom_fields,
        ..Default::default()
    };

    let compact = issue.compact_output("get_jira_issue with fields:[...] or compact:false");
    assert_eq!(
        compact["omitted"]["custom_fields"],
        serde_json::json!([
            { "id": "customfield_10042", "name": "Acceptance Criteria" },
            { "id": "customfield_10099" }
        ])
    );

    // Fetch by custom field display name, standard shorthand, customfield ID, and unknown field.
    let projected = issue.projected_output(&[
        "Acceptance Criteria".to_string(),
        "assignee".to_string(),
        "customfield_10099".to_string(),
        "linked_pages".to_string(),
        "nonexistent_field".to_string(),
    ]);
    assert_eq!(projected["key"], "ENG-99");
    assert_eq!(
        projected["fields"]["customfield_10042"]["name"],
        "Acceptance Criteria"
    );
    assert_eq!(
        projected["fields"]["customfield_10042"]["value"],
        "- Must return 200 OK\n- Must log audit event"
    );
    assert_eq!(
        projected["fields"]["summary.assignee"]["display_name"],
        "Elena Park"
    );
    assert_eq!(projected["fields"]["customfield_10099"]["value"], "Tier-1");
    assert_eq!(
        projected["missing_fields"],
        serde_json::json!(["nonexistent_field"])
    );
    assert_eq!(projected["incomplete"], serde_json::json!(["linked_pages"]));
    // Compact/full backwards compatibility when deserializing legacy JSON without custom_fields
    let legacy: IssueDetail =
        serde_json::from_str(r#"{"summary":{"id":"","key":"OLD-1","project_key":"","summary":"","status":{"id":"","name":"","category":"todo"},"priority":null,"issue_type":{"id":"","name":"","subtask":false,"epic":false},"assignee":null,"reporter":null,"parent_key":null,"parent_summary":null,"labels":[],"story_points":null,"sprint_id":null,"sprint_name":null,"comment_count":0,"attachment_count":0,"created_at":"","updated_at":"","web_url":""},"description_raw":"","description_markdown":"","description_blocks":[],"fix_versions":[],"components":[],"subtasks":[],"linked_issues":[],"linked_pages":[],"attachments":[],"comments":[]}"#)
            .unwrap();
    assert!(legacy.custom_fields.is_empty());
}
