use std::{collections::HashSet, sync::atomic::Ordering};

use anyhow::{bail, Result};
use reqwest::StatusCode;
use serde_json::{json, Value};

use crate::{
    adf::{blocks_to_markdown, parse_adf_value, parse_jira_wiki, parse_storage_xhtml},
    atlassian::{
        client::{
            first_nonempty_str, json_id_to_string, offset_page_state, parse_attachment_item,
            parse_user_summary, HttpStatusError,
        },
        AtlassianClient,
    },
    config::DeploymentKind,
    models::{
        IssueComment, IssueDetail, IssueSummary, JqlSearchPage, LinkedConfluencePage,
        ProjectSummary, SavedFilter, UserSummary,
    },
};

use super::{
    parse::{
        collect_confluence_links_from_text, extract_issue_custom_fields, extract_name_array,
        normalize_issue_summary, parse_confluence_url_parts, parse_issue_comment,
        parse_linked_issues, parse_page_id_from_query, parse_project_summary, parse_subtasks,
        push_unique_linked_page,
    },
    IssueSubresourceStatus,
};

const SEARCH_FIELDS: &[&str] = &[
    "summary",
    "status",
    "priority",
    "issuetype",
    "assignee",
    "reporter",
    "parent",
    "labels",
    "comment",
    "attachment",
    "created",
    "updated",
    "customfield_10016",
    "customfield_10020",
];

/// Focused summary + `updated` fields for lightweight open-issue revision checks
/// (excludes description, comments, attachments, renderedFields, and remote links).
const ISSUE_REVISION_FIELDS: &str = "summary,status,priority,issuetype,assignee,reporter,parent,labels,created,updated,customfield_10016,customfield_10020";

impl AtlassianClient {
    pub(crate) async fn get_agile_issue_fields(&self, key: &str, fields: &str) -> Result<Value> {
        let base = self.require_site_url()?;
        let key = urlencoding::encode(key);
        let fields = urlencoding::encode(fields);
        self.get_json(&format!(
            "{base}/rest/agile/1.0/issue/{key}?fields={fields}"
        ))
        .await
    }

    pub async fn list_projects(&self) -> Result<Vec<ProjectSummary>> {
        let base = self.require_site_url()?;
        match self.deployment() {
            DeploymentKind::Cloud => {
                if self.project_search_fallback.load(Ordering::Relaxed) {
                    let fallback = self
                        .get_json::<Value>(&format!("{base}/rest/api/3/project"))
                        .await?;
                    let items = fallback
                        .as_array()
                        .or_else(|| fallback.get("values").and_then(|v| v.as_array()))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    return Ok(items.iter().map(parse_project_summary).collect());
                }
                let mut start = 0usize;
                let mut all = Vec::new();
                let mut seen = HashSet::new();

                loop {
                    let search_url = if start == 0 {
                        format!("{base}/rest/api/3/project/search?maxResults=100")
                    } else {
                        format!("{base}/rest/api/3/project/search?maxResults=100&startAt={start}")
                    };
                    let val: Value = match self.get_json::<Value>(&search_url).await {
                        Ok(v) => v,
                        Err(err) if start == 0 => {
                            let should_fallback = err
                                .downcast_ref::<HttpStatusError>()
                                .map(|e| {
                                    matches!(
                                        e.status,
                                        StatusCode::NOT_FOUND
                                            | StatusCode::METHOD_NOT_ALLOWED
                                            | StatusCode::BAD_REQUEST
                                    )
                                })
                                .unwrap_or(false);
                            if should_fallback {
                                self.project_search_fallback.store(true, Ordering::Relaxed);
                                let fallback = self
                                    .get_json::<Value>(&format!("{base}/rest/api/3/project"))
                                    .await?;
                                let items = fallback
                                    .as_array()
                                    .or_else(|| fallback.get("values").and_then(|v| v.as_array()))
                                    .map(Vec::as_slice)
                                    .unwrap_or(&[]);
                                return Ok(items.iter().map(parse_project_summary).collect());
                            }
                            return Err(err);
                        }
                        Err(err) => return Err(err),
                    };

                    let items = val
                        .as_array()
                        .or_else(|| val.get("values").and_then(|v| v.as_array()))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let got = items.len();
                    let mut added = 0usize;
                    for item in items {
                        let proj = parse_project_summary(item);
                        if seen.insert(proj.key.clone()) {
                            all.push(proj);
                            added += 1;
                        }
                    }
                    if added == 0 {
                        break;
                    }
                    let (has_more, _) = offset_page_state(&val, start, got, 100);
                    if has_more == Some(false) {
                        break;
                    }
                    start += got;
                }

                Ok(all)
            }
            DeploymentKind::DataCenter => {
                let val: Value = self
                    .get_json::<Value>(&format!("{base}/rest/api/2/project"))
                    .await?;
                let items = val
                    .as_array()
                    .or_else(|| val.get("values").and_then(|v| v.as_array()))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                Ok(items.iter().map(parse_project_summary).collect())
            }
        }
    }

    pub async fn search_issues_jql(
        &self,
        jql: &str,
        limit: usize,
        page_token: Option<&str>,
        start_at: Option<usize>,
    ) -> Result<JqlSearchPage> {
        let trimmed_token = page_token.map(str::trim).filter(|s| !s.is_empty());
        if trimmed_token.is_some() && start_at.is_some() {
            bail!("specify either 'page_token' (Cloud) or 'start_at' (Data Center), not both");
        }
        let base = self.require_site_url()?;
        let max_results = limit.clamp(1, 100);

        match self.deployment() {
            DeploymentKind::Cloud => {
                // CRITICAL 2026 CLOUD REQUIREMENT: /rest/api/3/search was removed (410 Gone);
                // Cloud MUST use POST /rest/api/3/search/jql with nextPageToken pagination.
                let url = format!("{base}/rest/api/3/search/jql");
                let mut payload = json!({
                    "jql": jql,
                    "maxResults": max_results,
                    "fields": SEARCH_FIELDS,
                });
                if let Some(token) = trimmed_token {
                    payload["nextPageToken"] = Value::String(token.to_string());
                }

                let val: Value = self.post_query_json(&url, &payload).await?;
                let issues = val
                    .get("issues")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .map(|item| normalize_issue_summary(item, &base, self.deployment()))
                            .collect()
                    })
                    .unwrap_or_default();
                let next_page_token = val
                    .get("nextPageToken")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let total = val
                    .get("total")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize);

                Ok(JqlSearchPage {
                    issues,
                    next_page_token,
                    next_start_at: None,
                    total,
                })
            }
            DeploymentKind::DataCenter => {
                let url = format!("{base}/rest/api/2/search");
                let start = start_at.unwrap_or(0);
                let payload = json!({
                    "jql": jql,
                    "maxResults": max_results,
                    "startAt": start,
                    "fields": SEARCH_FIELDS,
                });

                let val: Value = self.post_query_json(&url, &payload).await?;
                let issues: Vec<IssueSummary> = val
                    .get("issues")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .map(|item| normalize_issue_summary(item, &base, self.deployment()))
                            .collect()
                    })
                    .unwrap_or_default();
                let total = val
                    .get("total")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize);
                let cur_start = val
                    .get("startAt")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize)
                    .unwrap_or(start);

                let next_start_at = if issues.is_empty() {
                    None
                } else if let Some(t) = total {
                    if cur_start + issues.len() < t {
                        Some(cur_start + issues.len())
                    } else {
                        None
                    }
                } else if issues.len() >= max_results {
                    Some(cur_start + issues.len())
                } else {
                    None
                };

                Ok(JqlSearchPage {
                    issues,
                    next_page_token: None,
                    next_start_at,
                    total,
                })
            }
        }
    }

    pub async fn get_issue_revision(&self, key: &str) -> Result<IssueSummary> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(key.trim());
        let url =
            format!("{base}/rest/api/{ver}/issue/{encoded_key}?fields={ISSUE_REVISION_FIELDS}");
        let val: Value = self.get_json(&url).await?;
        Ok(normalize_issue_summary(&val, &base, self.deployment()))
    }

    pub async fn list_issue_attachments(
        &self,
        key: &str,
    ) -> Result<Vec<crate::models::AttachmentItem>> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(key.trim());
        let url = format!("{base}/rest/api/{ver}/issue/{encoded_key}?fields=attachment");
        let val: Value = self.get_json(&url).await?;
        let attachments = val
            .get("fields")
            .and_then(|f| f.get("attachment"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|a| parse_attachment_item(a, &base))
                    .collect()
            })
            .unwrap_or_default();
        Ok(attachments)
    }

    pub async fn get_issue(&self, key: &str) -> Result<IssueDetail> {
        let (detail, _) = self.get_issue_with_meta(key).await?;
        Ok(detail)
    }

    pub async fn get_issue_with_meta(
        &self,
        key: &str,
    ) -> Result<(IssueDetail, IssueSubresourceStatus)> {
        let base = self.require_site_url()?;
        let encoded_key = urlencoding::encode(key);
        let url = match self.deployment() {
            DeploymentKind::Cloud => {
                format!("{base}/rest/api/3/issue/{encoded_key}?expand=renderedFields,names")
            }
            DeploymentKind::DataCenter => {
                format!("{base}/rest/api/2/issue/{encoded_key}?expand=names")
            }
        };

        let (val_res, remote_links_res) = tokio::join!(
            Box::pin(self.get_json::<Value>(&url)),
            Box::pin(self.get_issue_remote_confluence_links(key)),
        );
        let val: Value = val_res?;
        let summary = normalize_issue_summary(&val, &base, self.deployment());
        let fields = val.get("fields").unwrap_or(&Value::Null);

        let (description_raw, description_blocks) = match self.deployment() {
            DeploymentKind::Cloud => {
                let desc_val = fields.get("description").unwrap_or(&Value::Null);
                let rendered_html = val
                    .get("renderedFields")
                    .and_then(|r| r.get("description"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !desc_val.is_null() {
                    if let Some(s) = desc_val.as_str() {
                        (s.to_string(), parse_jira_wiki(s))
                    } else {
                        let raw = serde_json::to_string(desc_val).unwrap_or_default();
                        let mut blocks = parse_adf_value(desc_val);
                        if blocks.is_empty() && !rendered_html.trim().is_empty() {
                            blocks = parse_storage_xhtml(rendered_html);
                        }
                        (raw, blocks)
                    }
                } else if !rendered_html.trim().is_empty() {
                    (
                        rendered_html.to_string(),
                        parse_storage_xhtml(rendered_html),
                    )
                } else {
                    (String::new(), Vec::new())
                }
            }
            DeploymentKind::DataCenter => {
                let raw = fields
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let blocks = parse_jira_wiki(&raw);
                (raw, blocks)
            }
        };
        let description_markdown = blocks_to_markdown(&description_blocks);

        let fix_versions = extract_name_array(fields.get("fixVersions"));
        let components = extract_name_array(fields.get("components"));
        let subtasks = parse_subtasks(fields.get("subtasks"));
        let linked_issues = parse_linked_issues(fields.get("issuelinks"));
        let attachments = fields
            .get("attachment")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|a| parse_attachment_item(a, &base))
                    .collect()
            })
            .unwrap_or_default();
        let comments: Vec<IssueComment> = fields
            .get("comment")
            .and_then(|c| c.get("comments"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|c| parse_issue_comment(c, &summary.key, self.deployment()))
                    .collect()
            })
            .unwrap_or_default();

        let (mut linked_pages, remote_links_ok) = match remote_links_res {
            Ok(links) => (links, true),
            Err(_) => (Vec::new(), false),
        };
        collect_confluence_links_from_text(
            &description_blocks,
            &description_raw,
            &description_markdown,
            &comments,
            &mut linked_pages,
        );

        let mut incomplete = Vec::new();
        if !remote_links_ok {
            incomplete.push("linked_pages".to_string());
        }
        if comments.len() < summary.comment_count {
            incomplete.push("comments".to_string());
        }

        let custom_fields = extract_issue_custom_fields(&val, fields);

        Ok((
            IssueDetail {
                summary,
                description_raw,
                description_markdown,
                description_blocks,
                fix_versions,
                components,
                subtasks,
                linked_issues,
                linked_pages,
                attachments,
                comments,
                incomplete,
                custom_fields,
            },
            IssueSubresourceStatus { remote_links_ok },
        ))
    }

    pub async fn search_assignable_users(
        &self,
        project_or_issue_key: &str,
        query: &str,
    ) -> Result<Vec<UserSummary>> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(project_or_issue_key.trim());
        let encoded_query = urlencoding::encode(query.trim());

        let scope_param = if project_or_issue_key.contains('-') {
            format!("issueKey={encoded_key}")
        } else {
            format!("project={encoded_key}")
        };
        let query_param = match self.deployment() {
            DeploymentKind::Cloud => format!("query={encoded_query}"),
            DeploymentKind::DataCenter => format!("username={encoded_query}"),
        };

        let url = format!(
            "{base}/rest/api/{ver}/user/assignable/search?{scope_param}&{query_param}&maxResults=50"
        );
        let val: Value = self.get_json(&url).await?;
        let arr = val.as_array().map(Vec::as_slice).unwrap_or(&[]);
        Ok(arr
            .iter()
            .map(|u| parse_user_summary(u, self.deployment()))
            .collect())
    }

    pub async fn list_favourite_filters(&self) -> Result<Vec<SavedFilter>> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let url = format!("{base}/rest/api/{ver}/filter/favourite");

        let val: Value = self.get_json(&url).await?;
        let arr = val.as_array().map(Vec::as_slice).unwrap_or(&[]);
        Ok(arr
            .iter()
            .map(|f| SavedFilter {
                id: json_id_to_string(f.get("id")),
                name: first_nonempty_str(f, &["name"]),
                jql: first_nonempty_str(f, &["jql"]),
                builtin: false,
            })
            .collect())
    }

    pub async fn get_issue_remote_confluence_links(
        &self,
        key: &str,
    ) -> Result<Vec<LinkedConfluencePage>> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(key);
        let url = format!("{base}/rest/api/{ver}/issue/{encoded_key}/remotelink");

        let val: Value = self.get_json(&url).await?;
        let arr = val.as_array().map(Vec::as_slice).unwrap_or(&[]);
        let mut out = Vec::new();
        for item in arr {
            let app_type = item
                .get("application")
                .and_then(|a| a.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let obj = item.get("object").unwrap_or(&Value::Null);
            let web_url = first_nonempty_str(obj, &["url"]);
            let title = first_nonempty_str(obj, &["title"]);
            let global_id = item.get("globalId").and_then(|v| v.as_str()).unwrap_or("");

            if app_type.contains("confluence")
                || web_url.contains("/pages/")
                || web_url.contains("pageId=")
                || global_id.contains("pageId=")
            {
                let (url_page_id, space_key) = parse_confluence_url_parts(&web_url);
                let page_id = url_page_id
                    .or_else(|| parse_page_id_from_query(global_id))
                    .unwrap_or_default();
                let resolved_title = if title.is_empty() {
                    web_url.clone()
                } else {
                    title
                };
                push_unique_linked_page(
                    &mut out,
                    LinkedConfluencePage {
                        page_id,
                        title: resolved_title,
                        space_key,
                        web_url,
                    },
                );
            }
        }
        Ok(out)
    }

    pub fn my_open_issues_jql() -> &'static str {
        "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC"
    }
}
