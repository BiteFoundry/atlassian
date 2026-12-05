use anyhow::{bail, Context, Result};
use chrono::DateTime;
use serde_json::{json, Map, Value};

use crate::{
    adf::{markdown_to_adf, markdown_to_jira_wiki},
    atlassian::{
        body::{body_change, same_markdown, BodyEdit, BodyEditError},
        client::{first_nonempty_str, json_id_to_string, HttpStatusError},
        AtlassianClient,
    },
    config::DeploymentKind,
    models::{IssueDetail, IssueUpdate, OutgoingIssue},
};

struct IssueEditPlan {
    fields: Map<String, Value>,
    original_description: Value,
    current: Option<IssueDetail>,
}

impl AtlassianClient {
    pub async fn create_issue(&self, req: &OutgoingIssue) -> Result<IssueDetail> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let url = format!("{base}/rest/api/{ver}/issue");

        let mut fields = Map::new();
        fields.insert("project".into(), json!({ "key": req.project_key }));
        fields.insert("issuetype".into(), json!({ "name": req.issue_type }));
        fields.insert("summary".into(), Value::String(req.summary.clone()));
        fields.insert(
            "description".into(),
            match self.deployment() {
                DeploymentKind::Cloud => markdown_to_adf(&req.description_markdown),
                DeploymentKind::DataCenter => {
                    Value::String(markdown_to_jira_wiki(&req.description_markdown))
                }
            },
        );

        if let Some(ref p) = req
            .priority
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            fields.insert("priority".into(), json!({ "name": p }));
        }
        if let Some(ref aid) = req
            .assignee_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let assignee_obj = match self.deployment() {
                DeploymentKind::Cloud => json!({ "id": aid }),
                DeploymentKind::DataCenter => json!({ "name": aid }),
            };
            fields.insert("assignee".into(), assignee_obj);
        }
        if !req.labels.is_empty() {
            fields.insert("labels".into(), json!(req.labels));
        }
        if let Some(ref parent) = req
            .parent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            fields.insert("parent".into(), json!({ "key": parent }));
        }

        let created: Value = self.post_json(&url, &json!({ "fields": fields })).await?;
        let created_key = first_nonempty_str(&created, &["key", "id"]);
        if created_key.is_empty() {
            bail!("Issue creation response is missing a key.");
        }
        self.get_issue(&created_key).await
    }

    pub async fn update_issue(&self, key: &str, patch: &IssueUpdate) -> Result<IssueDetail> {
        self.edit_issue(
            key,
            patch,
            patch.description_markdown.as_deref().map(BodyEdit::Full),
        )
        .await
    }

    pub(crate) async fn edit_issue(
        &self,
        key: &str,
        patch: &IssueUpdate,
        body: Option<BodyEdit<'_>>,
    ) -> Result<IssueDetail> {
        let plan = self.prepare_issue_edit(key, patch, body).await?;
        if let Some(expected) = patch.expected_updated.as_deref().map(str::trim) {
            let current = self.get_issue_revision(key).await?.updated_at;
            if current.trim() != expected {
                return Err(HttpStatusError {
                    status: reqwest::StatusCode::CONFLICT,
                    message: format!(
                        "Jira issue {key} changed since it was read (expected updated {expected}, current {current}); nothing was written"
                    ),
                    body: String::new(),
                }
                .into());
            }
        }
        if !plan.fields.is_empty() {
            let url = self.issue_edit_url(key)?;
            self.put_json_empty(&url, &json!({ "fields": plan.fields }))
                .await?;
        } else if let Some(detail) = plan.current {
            return Ok(detail);
        }

        self.get_issue(key).await
    }

    pub(crate) async fn preview_issue_edit(
        &self,
        key: &str,
        patch: &IssueUpdate,
        body: Option<BodyEdit<'_>>,
    ) -> Result<Value> {
        let mut plan = self.prepare_issue_edit(key, patch, body).await?;
        if body.is_none() || matches!(body, Some(BodyEdit::Append(md)) if md.trim().is_empty()) {
            self.get_issue_revision(key).await?;
        }
        if let Some(description) = plan.fields.get_mut("description") {
            let representation = match self.deployment() {
                DeploymentKind::Cloud => "atlas_doc_format",
                DeploymentKind::DataCenter => "wiki",
            };
            *description = body_change(representation, &plan.original_description, description);
        }
        Ok(json!({
            "key": key,
            "changed": !plan.fields.is_empty(),
            "changes": plan.fields,
        }))
    }

    fn issue_edit_url(&self, key: &str) -> Result<String> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(key);
        Ok(format!("{base}/rest/api/{ver}/issue/{encoded_key}"))
    }

    async fn prepare_issue_edit(
        &self,
        key: &str,
        patch: &IssueUpdate,
        body: Option<BodyEdit<'_>>,
    ) -> Result<IssueEditPlan> {
        let mut fields = Map::new();
        if let Some(ref summary) = patch.summary {
            fields.insert("summary".into(), Value::String(summary.clone()));
        }
        if let Some(ref priority) = patch.priority {
            fields.insert("priority".into(), json!({ "name": priority }));
        }
        if let Some(ref assignee_opt) = patch.assignee_id {
            let val = match assignee_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(aid) => match self.deployment() {
                    DeploymentKind::Cloud => json!({ "id": aid }),
                    DeploymentKind::DataCenter => json!({ "name": aid }),
                },
                None => Value::Null,
            };
            fields.insert("assignee".into(), val);
        }
        if let Some(ref labels) = patch.labels {
            fields.insert("labels".into(), json!(labels));
        }

        let mut current = None;
        let mut original_description = Value::Null;
        let description = match body {
            Some(BodyEdit::Full(md)) => {
                let detail = self.get_issue(key).await?;
                let changed = !same_markdown(md, &detail.description_markdown);
                original_description = match self.deployment() {
                    DeploymentKind::Cloud => serde_json::from_str(&detail.description_raw)
                        .unwrap_or_else(|_| json!(detail.description_raw)),
                    DeploymentKind::DataCenter => json!(detail.description_raw),
                };
                current = Some(detail);
                changed.then(|| match self.deployment() {
                    DeploymentKind::Cloud => markdown_to_adf(md),
                    DeploymentKind::DataCenter => Value::String(markdown_to_jira_wiki(md)),
                })
            }
            Some(BodyEdit::Append(md)) if md.trim().is_empty() => None,
            Some(edit) => {
                let url = self.issue_edit_url(key)?;
                let source: Value = self
                    .get_json(&format!("{url}?fields=description&expand=renderedFields"))
                    .await?;
                let description = source.pointer("/fields/description").ok_or(BodyEditError(
                    "Jira did not return the original description",
                ))?;
                match self.deployment() {
                    DeploymentKind::Cloud => {
                        let original = if description.is_null() {
                            if source
                                .pointer("/renderedFields/description")
                                .and_then(Value::as_str)
                                .is_some_and(|html| !html.trim().is_empty())
                            {
                                return Err(BodyEditError("Jira returned rendered HTML without the original ADF description").into());
                            }
                            json!({"type": "doc", "version": 1, "content": []})
                        } else {
                            description.clone()
                        };
                        let updated = edit.adf(original.clone())?;
                        original_description = original;
                        updated
                    }
                    DeploymentKind::DataCenter => {
                        let original = if description.is_null() {
                            ""
                        } else {
                            description
                                .as_str()
                                .ok_or(BodyEditError("Jira did not return a wiki description"))?
                        };
                        original_description = json!(original);
                        edit.wiki(original)?.map(Value::String)
                    }
                }
            }
            None => None,
        };
        if let Some(description) = description {
            fields.insert("description".into(), description);
        }
        Ok(IssueEditPlan {
            fields,
            original_description,
            current,
        })
    }

    pub async fn delete_issue(&self, key: &str) -> Result<()> {
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(key);
        let url = format!("{base}/rest/api/{ver}/issue/{encoded_key}");
        self.delete_req(&url).await
    }

    pub async fn set_issue_parent(&self, key: &str, parent_key: &str) -> Result<String> {
        let key = key.trim();
        let parent_key = parent_key.trim();
        if key.is_empty() || parent_key.is_empty() || key.eq_ignore_ascii_case(parent_key) {
            bail!("provide an issue key and a different parent key");
        }
        if self.deployment() == DeploymentKind::DataCenter {
            return self.set_dc_issue_epic(key, parent_key).await;
        }
        let base = self.require_site_url()?;
        let key_segment = urlencoding::encode(key);
        let url = format!("{base}/rest/api/3/issue/{key_segment}");
        self.put_json_empty(&url, &json!({"fields": {"parent": {"key": parent_key}}}))
            .await?;
        let issue: Value = self
            .get_json(&format!("{url}?fields=parent"))
            .await
            .with_context(|| {
                format!("Jira accepted the parent update for {key}. Reading it back failed")
            })?;
        let actual = issue.pointer("/fields/parent/key").and_then(Value::as_str);
        match actual {
            Some(actual) if actual.eq_ignore_ascii_case(parent_key) => Ok(actual.to_owned()),
            _ => bail!("Jira accepted the parent update for {key}. Expected {parent_key}, observed {actual:?}"),
        }
    }

    async fn set_dc_issue_epic(&self, key: &str, epic_key: &str) -> Result<String> {
        let base = self.require_site_url()?;
        let key_segment = urlencoding::encode(key);
        let issue: Value = self
            .get_json(&format!(
                "{base}/rest/api/2/issue/{key_segment}?fields=issuetype"
            ))
            .await?;
        match issue.pointer("/fields/issuetype/subtask").and_then(Value::as_bool) {
            Some(true) => bail!("Jira Data Center supports setting an epic here. Change subtask parents in the Jira UI."),
            Some(false) => {}
            None => bail!("Jira did not return whether {key} is a subtask"),
        }
        let epic = urlencoding::encode(epic_key);
        self.post_json_empty(
            &format!("{base}/rest/agile/1.0/epic/{epic}/issue"),
            &json!({"issues": [key]}),
        )
        .await?;
        let issue = self
            .get_agile_issue_fields(key, "epic")
            .await
            .with_context(|| {
                format!("Jira accepted the epic update for {key}. Reading it back failed")
            })?;
        let actual = issue.pointer("/fields/epic/key").and_then(Value::as_str);
        match actual {
            Some(actual) if actual.eq_ignore_ascii_case(epic_key) => Ok(actual.to_owned()),
            _ => bail!(
                "Jira accepted the epic update for {key}. Expected {epic_key}, observed {actual:?}"
            ),
        }
    }

    pub async fn edit_issue_custom_fields(
        &self,
        key: &str,
        fields: &Map<String, Value>,
    ) -> Result<Map<String, Value>> {
        if key.trim().is_empty() {
            bail!("issue key must not be empty");
        }
        if fields.is_empty() {
            bail!("provide at least one custom field");
        }
        for field in fields.keys() {
            let valid = field
                .strip_prefix("customfield_")
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()));
            if !valid {
                bail!("invalid custom field ID '{field}'. Use customfield_<digits>");
            }
        }
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let encoded_key = urlencoding::encode(key.trim());
        let url = format!("{base}/rest/api/{ver}/issue/{encoded_key}");
        self.put_json_empty(&url, &json!({"fields": fields}))
            .await?;
        let selection = fields
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(",");
        let issue: Value = self
            .get_json(&format!("{url}?fields={}", urlencoding::encode(&selection)))
            .await
            .with_context(|| {
                format!("Jira accepted the custom field update for {key}. Reading it back failed")
            })?;
        let observed = issue.get("fields").and_then(Value::as_object);
        fields
            .keys()
            .map(|id| {
                let value = observed.and_then(|fields| fields.get(id)).with_context(|| {
                format!("Jira accepted the custom field update for {key}. The read omitted {id}")
            })?;
                Ok((id.clone(), value.clone()))
            })
            .collect()
    }

    pub async fn create_issue_link(
        &self,
        inward_key: &str,
        outward_key: &str,
        link_type: &str,
    ) -> Result<Value> {
        let (inward_key, outward_key, link_type) =
            (inward_key.trim(), outward_key.trim(), link_type.trim());
        if inward_key.is_empty()
            || outward_key.is_empty()
            || inward_key.eq_ignore_ascii_case(outward_key)
            || link_type.is_empty()
        {
            bail!("provide two distinct issue keys and a link type name");
        }
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        self.post_json_empty(
            &format!("{base}/rest/api/{ver}/issueLink"),
            &json!({
                "inwardIssue": {"key": inward_key},
                "outwardIssue": {"key": outward_key},
                "type": {"name": link_type}
            }),
        )
        .await?;

        let encoded_key = urlencoding::encode(inward_key);
        let issue: Value = self
            .get_json(&format!(
                "{base}/rest/api/{ver}/issue/{encoded_key}?fields=issuelinks"
            ))
            .await
            .context("Jira accepted the issue link. Reading it back failed")?;
        let link = issue
            .pointer("/fields/issuelinks")
            .and_then(Value::as_array)
            .and_then(|links| {
                links.iter().find(|link| {
                    let type_matches = link
                        .pointer("/type/name")
                        .and_then(Value::as_str)
                        .is_some_and(|name| name.eq_ignore_ascii_case(link_type));
                    let symmetric = link
                        .pointer("/type/inward")
                        .and_then(Value::as_str)
                        .is_some_and(|label| {
                            Some(label) == link.pointer("/type/outward").and_then(Value::as_str)
                        });
                    let matches_outward = |path| {
                        link.pointer(path)
                            .and_then(Value::as_str)
                            .is_some_and(|key| key.eq_ignore_ascii_case(outward_key))
                    };
                    type_matches
                        && (matches_outward("/outwardIssue/key")
                            || (symmetric && matches_outward("/inwardIssue/key")))
                })
            });
        let id = json_id_to_string(link.and_then(|link| link.get("id")));
        if id.is_empty() {
            bail!("Jira accepted the issue link. The read did not contain a matching link ID");
        }
        Ok(
            json!({ "id": id, "type": link_type, "inward_key": inward_key, "outward_key": outward_key }),
        )
    }

    pub async fn log_issue_work(
        &self,
        key: &str,
        seconds: i32,
        started: Option<&str>,
        comment: Option<&str>,
    ) -> Result<Value> {
        if key.trim().is_empty() || seconds <= 0 {
            bail!("provide an issue key and a positive number of seconds");
        }
        let mut payload = json!({"timeSpentSeconds": seconds});
        if let Some(started) = started {
            let time = DateTime::parse_from_rfc3339(started)
                .context("started must be an RFC 3339 date and time with a timezone")?;
            payload["started"] = json!(time.format("%Y-%m-%dT%H:%M:%S%.3f%z").to_string());
        }
        if let Some(comment) = comment.filter(|value| !value.trim().is_empty()) {
            payload["comment"] = match self.deployment() {
                DeploymentKind::Cloud => markdown_to_adf(comment),
                DeploymentKind::DataCenter => json!(markdown_to_jira_wiki(comment)),
            };
        }
        let base = self.require_site_url()?;
        let ver = self.jira_api_version();
        let key_segment = urlencoding::encode(key.trim());
        let url = format!("{base}/rest/api/{ver}/issue/{key_segment}/worklog");
        // A gateway error can occur after a worklog is saved. Leave retries to callers
        // that can inspect the issue's worklogs before making another POST.
        let created: Value = self
            .post_json_once(&format!("{url}?adjustEstimate=leave"), &payload)
            .await
            .context("Worklog creation failed. Check the issue's worklogs before retrying")?;
        let id = json_id_to_string(created.get("id"));
        if id.is_empty() {
            bail!("Jira accepted the worklog. The response omitted its ID");
        }
        let logged: Value = self
            .get_json(&format!("{url}/{}", urlencoding::encode(&id)))
            .await
            .with_context(|| format!("Jira created worklog {id}. Reading it back failed"))?;
        if logged.get("timeSpentSeconds").and_then(Value::as_i64) != Some(i64::from(seconds)) {
            bail!("Jira created worklog {id}. The read did not confirm {seconds} seconds");
        }
        Ok(logged)
    }
}
