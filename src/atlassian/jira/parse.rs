use regex::Regex;
use serde_json::Value;

use crate::{
    adf::{blocks_to_markdown, extract_cross_refs, parse_adf_value, parse_jira_wiki},
    atlassian::client::{first_nonempty_str, json_id_to_string, parse_user_summary},
    config::DeploymentKind,
    models::{
        CrossRefTarget, IssueComment, IssuePriority, IssueStatus, IssueSummary, IssueType,
        LinkedConfluencePage, LinkedIssueItem, ProjectSummary, StatusCategory, SubtaskSummary,
    },
};

pub(crate) fn normalize_issue_summary(
    val: &Value,
    site_url: &str,
    deployment: DeploymentKind,
) -> IssueSummary {
    let id = json_id_to_string(val.get("id"));
    let key = first_nonempty_str(val, &["key"]);
    let fields = val.get("fields").unwrap_or(&Value::Null);

    let project_key = fields
        .get("project")
        .and_then(|p| p.get("key"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| key.split('-').next().unwrap_or("").to_string());

    let summary = first_nonempty_str(fields, &["summary"]);
    let status = parse_issue_status(fields.get("status").unwrap_or(&Value::Null));

    let priority = fields
        .get("priority")
        .filter(|v| !v.is_null())
        .map(|p| IssuePriority {
            id: json_id_to_string(p.get("id")),
            name: first_nonempty_str(p, &["name"]),
        });

    let it = fields.get("issuetype").unwrap_or(&Value::Null);
    let it_name = first_nonempty_str(it, &["name"]);
    let issue_type = IssueType {
        id: json_id_to_string(it.get("id")),
        name: it_name.clone(),
        subtask: it.get("subtask").and_then(|v| v.as_bool()).unwrap_or(false),
        epic: it.get("hierarchyLevel").and_then(|v| v.as_i64()) == Some(1)
            || it_name.eq_ignore_ascii_case("epic"),
    };

    let assignee = fields
        .get("assignee")
        .filter(|v| !v.is_null())
        .map(|u| parse_user_summary(u, deployment));
    let reporter = fields
        .get("reporter")
        .filter(|v| !v.is_null())
        .map(|u| parse_user_summary(u, deployment));

    let parent = fields.get("parent").filter(|v| !v.is_null());
    let parent_key = parent
        .and_then(|p| p.get("key"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let parent_summary = parent
        .and_then(|p| p.get("fields"))
        .and_then(|f| f.get("summary"))
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let labels = fields
        .get("labels")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let story_points = fields.get("customfield_10016").and_then(|v| v.as_f64());
    let (sprint_id, sprint_name) = parse_sprint_field(fields.get("customfield_10020"));

    let comment_count = fields
        .get("comment")
        .and_then(|c| {
            c.get("total")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .or_else(|| {
                    c.get("comments")
                        .and_then(|v| v.as_array())
                        .map(|a| a.len())
                })
        })
        .unwrap_or(0);

    let attachment_count = fields
        .get("attachment")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);

    let created_at = first_nonempty_str(fields, &["created"]);
    let updated_at = first_nonempty_str(fields, &["updated"]);
    let web_url = if !site_url.trim().is_empty() && !key.is_empty() {
        format!("{}/browse/{}", site_url.trim_end_matches('/'), key)
    } else {
        String::new()
    };

    IssueSummary {
        id,
        key,
        project_key,
        summary,
        status,
        priority,
        issue_type,
        assignee,
        reporter,
        parent_key,
        parent_summary,
        labels,
        story_points,
        sprint_id,
        sprint_name,
        comment_count,
        attachment_count,
        created_at,
        updated_at,
        web_url,
    }
}

fn is_nonempty_custom_field_value(val: &Value) -> bool {
    match val {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(arr) => !arr.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    }
}

pub(super) fn extract_issue_custom_fields(
    issue_val: &Value,
    fields: &Value,
) -> std::collections::BTreeMap<String, crate::models::IssueCustomField> {
    let mut out = std::collections::BTreeMap::new();
    let Some(map) = fields.as_object() else {
        return out;
    };
    let names = issue_val.get("names").and_then(|v| v.as_object());

    for (key, value) in map {
        if !key.starts_with("customfield_")
            || key == "customfield_10016"
            || key == "customfield_10020"
            || !is_nonempty_custom_field_value(value)
        {
            continue;
        }
        let name = names
            .and_then(|n| n.get(key))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let markdown = if value.get("type").and_then(|v| v.as_str()) == Some("doc")
            && value.get("content").is_some()
        {
            let md = blocks_to_markdown(&parse_adf_value(value));
            if md.trim().is_empty() {
                None
            } else {
                Some(md)
            }
        } else {
            None
        };
        out.insert(
            key.clone(),
            crate::models::IssueCustomField {
                name,
                value: value.clone(),
                markdown,
            },
        );
    }
    out
}

pub(super) fn parse_project_summary(val: &Value) -> ProjectSummary {
    let lead_name = val
        .get("lead")
        .and_then(|l| l.get("displayName"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let avatar_url = val.get("avatarUrls").and_then(|urls| {
        ["48x48", "32x32", "24x24", "16x16"]
            .iter()
            .find_map(|k| urls.get(*k).and_then(|v| v.as_str()))
            .map(str::to_string)
    });
    ProjectSummary {
        id: json_id_to_string(val.get("id")),
        key: first_nonempty_str(val, &["key"]),
        name: first_nonempty_str(val, &["name"]),
        project_type: first_nonempty_str(val, &["projectTypeKey"]),
        lead_name,
        avatar_url,
        pinned: false,
    }
}

pub(super) fn parse_issue_status(val: &Value) -> IssueStatus {
    let cat_key = val
        .get("statusCategory")
        .and_then(|c| {
            c.get("key")
                .or_else(|| c.get("name"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or("");
    IssueStatus {
        id: json_id_to_string(val.get("id")),
        name: first_nonempty_str(val, &["name"]),
        category: StatusCategory::from_atlassian_key(cat_key),
    }
}

fn parse_sprint_field(val: Option<&Value>) -> (Option<i64>, Option<String>) {
    let Some(val) = val else {
        return (None, None);
    };
    if val.is_null() {
        return (None, None);
    }

    if let Some(arr) = val.as_array() {
        // Prefer active sprint, else last sprint in list.
        let Some(picked) = arr
            .iter()
            .find(|item| {
                item.get("state")
                    .and_then(|v| v.as_str())
                    .map(|s| s.eq_ignore_ascii_case("active"))
                    .unwrap_or(false)
            })
            .or_else(|| arr.last())
        else {
            return (None, None);
        };
        return extract_single_sprint(picked);
    }

    extract_single_sprint(val)
}

fn extract_single_sprint(val: &Value) -> (Option<i64>, Option<String>) {
    static SPRINT_ID_RE: std::sync::LazyLock<Regex> =
        std::sync::LazyLock::new(|| Regex::new(r"\bid=(\d+)").expect("valid sprint id regex"));
    static SPRINT_NAME_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"\bname=([^,\]]+)").expect("valid sprint name regex")
    });
    if let Some(obj) = val.as_object() {
        let id = obj.get("id").and_then(|v| v.as_i64());
        let name = obj.get("name").and_then(|v| v.as_str()).map(str::to_string);
        return (id, name);
    }
    // Data Center GreenHopper legacy string format: `...Sprint@...[id=42,rapidViewId=1,state=ACTIVE,name=Sprint 42,...]`
    if let Some(raw) = val.as_str() {
        let id = SPRINT_ID_RE
            .captures(raw)
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<i64>().ok());
        let name = SPRINT_NAME_RE
            .captures(raw)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim().to_string());
        return (id, name);
    }
    (None, None)
}

pub(super) fn extract_name_array(val: Option<&Value>) -> Vec<String> {
    val.and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.get("name")
                        .and_then(|v| v.as_str())
                        .or_else(|| item.as_str())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn parse_subtasks(val: Option<&Value>) -> Vec<SubtaskSummary> {
    val.and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|sub| {
                    let fields = sub.get("fields").unwrap_or(&Value::Null);
                    SubtaskSummary {
                        key: first_nonempty_str(sub, &["key"]),
                        summary: first_nonempty_str(fields, &["summary"]),
                        status: parse_issue_status(fields.get("status").unwrap_or(&Value::Null)),
                        issue_type: fields
                            .get("issuetype")
                            .and_then(|it| it.get("name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        assignee_name: fields
                            .get("assignee")
                            .and_then(|a| a.get("displayName"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn parse_linked_issues(val: Option<&Value>) -> Vec<LinkedIssueItem> {
    let Some(arr) = val.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for link in arr {
        let link_type = link
            .get("type")
            .and_then(|t| t.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if let Some(outward) = link.get("outwardIssue").filter(|v| !v.is_null()) {
            let relation_label = link
                .get("type")
                .and_then(|t| t.get("outward"))
                .and_then(|v| v.as_str())
                .unwrap_or(&link_type)
                .to_string();
            let fields = outward.get("fields").unwrap_or(&Value::Null);
            out.push(LinkedIssueItem {
                link_type: link_type.clone(),
                direction: "outward".into(),
                relation_label,
                key: first_nonempty_str(outward, &["key"]),
                summary: first_nonempty_str(fields, &["summary"]),
                status: parse_issue_status(fields.get("status").unwrap_or(&Value::Null)),
            });
        }
        if let Some(inward) = link.get("inwardIssue").filter(|v| !v.is_null()) {
            let relation_label = link
                .get("type")
                .and_then(|t| t.get("inward"))
                .and_then(|v| v.as_str())
                .unwrap_or(&link_type)
                .to_string();
            let fields = inward.get("fields").unwrap_or(&Value::Null);
            out.push(LinkedIssueItem {
                link_type,
                direction: "inward".into(),
                relation_label,
                key: first_nonempty_str(inward, &["key"]),
                summary: first_nonempty_str(fields, &["summary"]),
                status: parse_issue_status(fields.get("status").unwrap_or(&Value::Null)),
            });
        }
    }
    out
}

pub(super) fn parse_issue_comment(
    val: &Value,
    issue_key: &str,
    deployment: DeploymentKind,
) -> IssueComment {
    let id = json_id_to_string(val.get("id"));
    let author = val
        .get("author")
        .filter(|v| !v.is_null())
        .map(|u| parse_user_summary(u, deployment))
        .unwrap_or_default();

    let body_val = val.get("body").unwrap_or(&Value::Null);
    let (body_raw, blocks) = if let Some(s) = body_val.as_str() {
        (s.to_string(), parse_jira_wiki(s))
    } else if !body_val.is_null() {
        let raw = serde_json::to_string(body_val).unwrap_or_default();
        (raw, parse_adf_value(body_val))
    } else {
        (String::new(), Vec::new())
    };
    let body_markdown = blocks_to_markdown(&blocks);

    IssueComment {
        id,
        issue_key: issue_key.to_string(),
        author,
        body_raw,
        body_markdown,
        blocks,
        created_at: first_nonempty_str(val, &["created"]),
        updated_at: first_nonempty_str(val, &["updated"]),
    }
}

pub(super) fn collect_confluence_links_from_text(
    desc_blocks: &[crate::models::DocBlock],
    desc_raw: &str,
    desc_md: &str,
    comments: &[IssueComment],
    out: &mut Vec<LinkedConfluencePage>,
) {
    let mut scan_sources: Vec<(&[crate::models::DocBlock], &str)> =
        vec![(desc_blocks, desc_raw), (&[], desc_md)];
    for c in comments {
        scan_sources.push((&c.blocks, &c.body_raw));
        scan_sources.push((&[], &c.body_markdown));
    }

    static CONFLUENCE_URL_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r#"https?://[^\s"'<>)\]]+(?:/pages/\d+[^\s"'<>)\]]*|pageId=\d+[^\s"'<>)\]]*)"#)
            .expect("valid confluence url regex")
    });

    for (blocks, text) in scan_sources {
        for xref in extract_cross_refs(blocks, text) {
            if let CrossRefTarget::ConfluencePage { page_id, title } = xref {
                if !page_id.is_empty() {
                    push_unique_linked_page(
                        out,
                        LinkedConfluencePage {
                            page_id: page_id.clone(),
                            title: title.unwrap_or_else(|| format!("Page {page_id}")),
                            space_key: None,
                            web_url: String::new(),
                        },
                    );
                }
            }
        }
        for m in CONFLUENCE_URL_RE.find_iter(text) {
            let found_url = m.as_str().trim_end_matches(['.', ',', ';']);
            let (page_id_opt, space_key) = parse_confluence_url_parts(found_url);
            if let Some(page_id) = page_id_opt {
                push_unique_linked_page(
                    out,
                    LinkedConfluencePage {
                        page_id: page_id.clone(),
                        title: format!("Page {page_id}"),
                        space_key,
                        web_url: found_url.to_string(),
                    },
                );
            }
        }
    }
}

pub(super) fn parse_confluence_url_parts(url: &str) -> (Option<String>, Option<String>) {
    static SPACE_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"/spaces/([^/?#]+)/pages/").expect("valid confluence space regex")
    });
    static PAGE_ID_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"/pages/(\d+)").expect("valid confluence page id regex")
    });

    let space_key = SPACE_RE
        .captures(url)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string());

    let page_id = PAGE_ID_RE
        .captures(url)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .or_else(|| parse_page_id_from_query(url));

    (page_id, space_key)
}

pub(super) fn parse_page_id_from_query(input: &str) -> Option<String> {
    static QUERY_PAGE_ID_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"pageId=(\d+)").expect("valid confluence query pageId regex")
    });
    QUERY_PAGE_ID_RE
        .captures(input)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub(super) fn push_unique_linked_page(
    out: &mut Vec<LinkedConfluencePage>,
    candidate: LinkedConfluencePage,
) {
    if !candidate.page_id.is_empty() {
        if let Some(existing) = out.iter_mut().find(|p| p.page_id == candidate.page_id) {
            if existing.web_url.is_empty() && !candidate.web_url.is_empty() {
                existing.web_url = candidate.web_url;
            }
            if existing.space_key.is_none() && candidate.space_key.is_some() {
                existing.space_key = candidate.space_key;
            }
            return;
        }
    } else if out.iter().any(|p| p.web_url == candidate.web_url) {
        return;
    }
    out.push(candidate);
}
