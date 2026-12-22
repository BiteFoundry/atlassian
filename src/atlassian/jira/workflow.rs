use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::{
    adf::{markdown_to_adf, markdown_to_jira_wiki},
    atlassian::{
        client::{first_nonempty_str, json_id_to_string, offset_page_state, CodedError},
        AtlassianClient,
    },
    config::DeploymentKind,
    models::{IssueComment, IssueTransition},
};

use super::parse::{parse_issue_comment, parse_issue_status};

impl AtlassianClient {
    pub async fn list_transitions(&self, key: &str) -> Result<Vec<IssueTransition>> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(key);
        let url = format!("{base}/rest/api/{ver}/issue/{encoded_key}/transitions");

        let val: Value = self.get_json(&url).await?;
        let items = val
            .get("transitions")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        Ok(items
            .iter()
            .map(|t| {
                let to = t.get("to").unwrap_or(&Value::Null);
                IssueTransition {
                    id: json_id_to_string(t.get("id")),
                    name: first_nonempty_str(t, &["name"]),
                    to_status: parse_issue_status(to),
                }
            })
            .collect())
    }

    pub async fn transition_issue(
        &self,
        key: &str,
        transition_id_or_name: &str,
        comment_markdown: Option<&str>,
    ) -> Result<Option<IssueTransition>> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(key);
        let target = transition_id_or_name.trim();
        if target.is_empty() {
            bail!("Please provide a transition ID or name.");
        }

        let (resolved_id, selected) = if target.chars().all(|c| c.is_ascii_digit()) {
            (target.to_string(), None)
        } else {
            let transitions = self.list_transitions(key).await?;
            let chosen = if let Some(exact_id) = transitions.iter().find(|t| t.id == target) {
                exact_id.clone()
            } else {
                let by_name: Vec<&IssueTransition> = transitions
                    .iter()
                    .filter(|t| t.name.eq_ignore_ascii_case(target))
                    .collect();
                let matches = if !by_name.is_empty() {
                    by_name
                } else {
                    transitions
                        .iter()
                        .filter(|t| t.to_status.name.eq_ignore_ascii_case(target))
                        .collect()
                };
                match matches.as_slice() {
                    [only] => (*only).clone(),
                    [] => {
                        return Err(anyhow!("Transition '{target}' not found on issue {key}."));
                    }
                    many => {
                        let list = many
                            .iter()
                            .map(|t| format!("[{}] {} -> {}", t.id, t.name, t.to_status.name))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let candidates: Vec<Value> = many
                            .iter()
                            .map(|t| {
                                json!({
                                    "id": t.id,
                                    "name": t.name,
                                    "to_status": t.to_status.name,
                                })
                            })
                            .collect();
                        return Err(CodedError {
                            code: "ambiguous_transition",
                            message: format!(
                                "Multiple transitions ({}) match '{target}' on issue {key}. Specify a transition ID: {list}",
                                many.len()
                            ),
                            details: Some(json!({ "candidates": candidates })),
                        }
                        .into());
                    }
                }
            };
            (chosen.id.clone(), Some(chosen))
        };

        let url = format!("{base}/rest/api/{ver}/issue/{encoded_key}/transitions");
        let mut payload = json!({ "transition": { "id": resolved_id } });
        if let Some(comment) = comment_markdown.map(str::trim).filter(|s| !s.is_empty()) {
            payload["update"] =
                json!({ "comment": [{ "add": self.build_comment_payload(comment) }] });
        }
        self.post_json_empty(&url, &payload).await?;

        Ok(selected)
    }

    pub async fn assign_issue(&self, key: &str, assignee_id: Option<&str>) -> Result<()> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(key);
        let url = format!("{base}/rest/api/{ver}/issue/{encoded_key}/assignee");

        let clean_id = assignee_id.map(str::trim).filter(|s| !s.is_empty());
        let body = match self.deployment() {
            DeploymentKind::Cloud => json!({ "accountId": clean_id }),
            DeploymentKind::DataCenter => json!({ "name": clean_id }),
        };

        self.put_json_empty(&url, &body).await
    }

    /// One page of issue comments plus the total the server reported, when it did.
    pub async fn list_issue_comments_page(
        &self,
        key: &str,
        limit: usize,
        start: usize,
    ) -> Result<(crate::models::ListPage<IssueComment>, Option<usize>)> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(key);
        let max_results = limit.clamp(1, 100);
        let url = format!(
            "{base}/rest/api/{ver}/issue/{encoded_key}/comment?startAt={start}&maxResults={max_results}"
        );

        let val: Value = self.get_json(&url).await?;
        let arr = val
            .get("comments")
            .and_then(|v| v.as_array())
            .or_else(|| val.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let items: Vec<IssueComment> = arr
            .iter()
            .map(|c| parse_issue_comment(c, key, self.deployment()))
            .collect();
        let total = val.get("total").and_then(Value::as_u64).map(|n| n as usize);
        let (has_more, next_cursor) = offset_page_state(&val, start, items.len(), max_results);
        Ok((
            crate::models::ListPage {
                items,
                has_more,
                next_cursor,
            },
            total,
        ))
    }

    fn build_comment_payload(&self, body_markdown: &str) -> Value {
        match self.deployment() {
            DeploymentKind::Cloud => json!({ "body": markdown_to_adf(body_markdown) }),
            DeploymentKind::DataCenter => {
                json!({ "body": markdown_to_jira_wiki(body_markdown) })
            }
        }
    }

    pub async fn add_issue_comment(&self, key: &str, body_markdown: &str) -> Result<IssueComment> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(key);
        let url = format!("{base}/rest/api/{ver}/issue/{encoded_key}/comment");

        let body_val = self.build_comment_payload(body_markdown);
        let resp: Value = self.post_json(&url, &body_val).await?;
        Ok(parse_issue_comment(&resp, key, self.deployment()))
    }
}
