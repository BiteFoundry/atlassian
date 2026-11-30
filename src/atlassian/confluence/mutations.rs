use std::collections::HashSet;

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

use crate::{
    adf::{markdown_to_adf, markdown_to_storage_xhtml},
    atlassian::{
        body::{body_change, same_markdown, BodyEdit, BodyEditError},
        client::json_id_to_string,
        AtlassianClient,
    },
    config::DeploymentKind,
    models::{OutgoingPage, PageDetail, PageSummary, PageUpdate},
};

use super::parse::{
    check_page_base_version, parse_dc_page_summary, validate_page_label, validate_source_version,
};

impl AtlassianClient {
    pub async fn create_page(&self, req: &OutgoingPage) -> Result<PageDetail> {
        let conf_root = self.require_confluence_root()?;

        let created_id = match self.deployment() {
            DeploymentKind::Cloud => {
                let (space_id, _) = self.resolve_cloud_space_id(&req.space_id_or_key).await?;
                let adf_str = serde_json::to_string(&markdown_to_adf(&req.body_markdown))
                    .context("Failed to serialize ADF")?;
                let mut payload = Map::new();
                payload.insert("spaceId".into(), Value::String(space_id));
                payload.insert("status".into(), Value::String("current".into()));
                payload.insert("title".into(), Value::String(req.title.clone()));
                if let Some(pid) = req
                    .parent_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    payload.insert("parentId".into(), Value::String(pid.to_string()));
                }
                payload.insert(
                    "body".into(),
                    json!({
                        "representation": "atlas_doc_format",
                        "value": adf_str,
                    }),
                );

                let resp: Value = self
                    .post_json(
                        &format!("{conf_root}/api/v2/pages"),
                        &Value::Object(payload),
                    )
                    .await?;
                json_id_to_string(resp.get("id"))
            }
            DeploymentKind::DataCenter => {
                let storage_html = markdown_to_storage_xhtml(&req.body_markdown);
                let mut payload = Map::new();
                payload.insert("type".into(), Value::String("page".into()));
                payload.insert("title".into(), Value::String(req.title.clone()));
                payload.insert("space".into(), json!({ "key": req.space_id_or_key }));
                if let Some(ref pid) = req
                    .parent_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    payload.insert("ancestors".into(), json!([{ "id": pid }]));
                }
                payload.insert(
                    "body".into(),
                    json!({
                        "storage": {
                            "value": storage_html,
                            "representation": "storage",
                        }
                    }),
                );

                let resp: Value = self
                    .post_json(
                        &format!("{conf_root}/rest/api/content"),
                        &Value::Object(payload),
                    )
                    .await?;
                json_id_to_string(resp.get("id"))
            }
        };

        if created_id.is_empty() {
            bail!("Page creation response is missing an id.");
        }
        self.get_page(&created_id).await
    }

    pub(crate) async fn edit_page(
        &self,
        page_id: &str,
        title: Option<String>,
        body: Option<BodyEdit<'_>>,
        prev_version: Option<i32>,
        version_message: Option<String>,
    ) -> Result<PageDetail> {
        let (current, patch) = self
            .prepare_page_edit(page_id, title, body, prev_version, version_message)
            .await?;
        match patch {
            Some(patch) => self.update_page(page_id, &patch).await,
            None => Ok(current),
        }
    }

    pub(crate) async fn preview_page_edit(
        &self,
        page_id: &str,
        title: Option<String>,
        body: Option<BodyEdit<'_>>,
        prev_version: Option<i32>,
        version_message: Option<String>,
    ) -> Result<Value> {
        let (current, patch) = self
            .prepare_page_edit(page_id, title, body, prev_version, version_message)
            .await?;
        let mut changes = Map::new();
        let prev_version = current.summary.version_number;
        let mut next_version = prev_version;
        if let Some(patch) = &patch {
            let payload = self.page_update_payload(page_id, patch)?;
            next_version = prev_version + 1;
            if patch.title != current.summary.title {
                changes.insert("title".into(), payload["title"].clone());
            }
            if patch.version_message.is_some() {
                changes.insert(
                    "version_message".into(),
                    payload["version"]["message"].clone(),
                );
            }
            let body = match self.deployment() {
                DeploymentKind::Cloud => &payload["body"],
                DeploymentKind::DataCenter => &payload["body"]["storage"],
            };
            let representation = body["representation"].as_str().unwrap_or_default();
            let raw = body["value"].as_str().unwrap_or_default();
            if raw != current.body_raw || representation != current.body_representation {
                let native_body = |format: &str, raw: &str| {
                    if format == "atlas_doc_format" {
                        serde_json::from_str(raw).unwrap_or_else(|_| json!(raw))
                    } else {
                        json!(raw)
                    }
                };
                changes.insert(
                    "body".into(),
                    body_change(
                        representation,
                        &native_body(&current.body_representation, &current.body_raw),
                        &native_body(representation, raw),
                    ),
                );
            }
        }
        Ok(json!({
            "page_id": page_id,
            "changed": patch.is_some(),
            "prev_version": prev_version,
            "next_version": next_version,
            "changes": changes,
        }))
    }

    async fn prepare_page_edit(
        &self,
        page_id: &str,
        title: Option<String>,
        body: Option<BodyEdit<'_>>,
        prev_version: Option<i32>,
        version_message: Option<String>,
    ) -> Result<(PageDetail, Option<PageUpdate>)> {
        if title.is_none() && body.is_none() && version_message.is_none() {
            return Err(BodyEditError("at least one page change must be provided").into());
        }
        if title.as_ref().is_some_and(|title| title.trim().is_empty()) {
            return Err(BodyEditError("title must not be empty").into());
        }
        if body.is_some() && prev_version.unwrap_or(0) <= 0 {
            return Err(BodyEditError(
                "prev_version (>= 1) is required for body edits. Read the current page first and use its version_number.",
            ).into());
        }

        if matches!(body, Some(BodyEdit::Section(_))) && self.deployment() != DeploymentKind::Cloud
        {
            return Err(
                BodyEditError("section replacement requires a Confluence Cloud ADF page").into(),
            );
        }
        let (current, _) = self.fetch_page(page_id, true, None).await?;
        let version = current.summary.version_number;
        let prev_version = prev_version.filter(|&v| v > 0).unwrap_or(version);
        check_page_base_version(prev_version, version)?;

        let title = title.unwrap_or_else(|| current.summary.title.clone());
        let mut patch = PageUpdate {
            title,
            prev_version,
            version_message,
            body_raw_passthrough: Some(current.body_raw.clone()),
            body_representation: Some(current.body_representation.clone()),
            ..Default::default()
        };
        let body_changed = match body {
            None => false,
            Some(BodyEdit::Full(md)) if !same_markdown(md, &current.body_markdown) => {
                patch.body_markdown = md.to_owned();
                patch.body_raw_passthrough = None;
                patch.body_representation = None;
                true
            }
            Some(BodyEdit::Full(_)) => false,
            Some(BodyEdit::Append(md)) if md.trim().is_empty() => false,
            Some(edit) => {
                let updated = match current.body_representation.as_str() {
                    "atlas_doc_format" => edit
                        .adf(
                            serde_json::from_str(&current.body_raw)
                                .map_err(|_| BodyEditError("Confluence returned malformed ADF"))?,
                        )?
                        .map(|doc| serde_json::to_string(&doc))
                        .transpose()?,
                    "storage" => edit.storage(&current.body_raw)?,
                    _ => {
                        return Err(
                            BodyEditError("unsupported Confluence body representation").into()
                        )
                    }
                };
                if let Some(raw) = updated {
                    patch.body_raw_passthrough = Some(raw);
                    true
                } else {
                    false
                }
            }
        };
        if !body_changed && patch.title == current.summary.title && patch.version_message.is_none()
        {
            return Ok((current, None));
        }
        Ok((current, Some(patch)))
    }

    pub async fn update_page(&self, page_id: &str, patch: &PageUpdate) -> Result<PageDetail> {
        let conf_root = self.require_confluence_root()?;
        let encoded_id = urlencoding::encode(page_id.trim());
        let url = match self.deployment() {
            DeploymentKind::Cloud => format!("{conf_root}/api/v2/pages/{encoded_id}"),
            DeploymentKind::DataCenter => format!("{conf_root}/rest/api/content/{encoded_id}"),
        };
        let payload = self.page_update_payload(page_id, patch)?;
        let _: Value = self.put_json(&url, &payload).await?;
        self.get_page(page_id).await
    }

    fn page_update_payload(&self, page_id: &str, patch: &PageUpdate) -> Result<Value> {
        let next_version = patch.prev_version.checked_add(1).ok_or(BodyEditError(
            "prev_version exceeds the supported version range",
        ))?;
        let version_message = patch.version_message.clone().unwrap_or_default();

        match self.deployment() {
            DeploymentKind::Cloud => {
                let (representation, body_value) = match patch.body_raw_passthrough.as_deref() {
                    Some(raw) => {
                        let repr = patch
                            .body_representation
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| matches!(*s, "atlas_doc_format" | "storage"))
                            .unwrap_or("atlas_doc_format");
                        (repr, raw.to_string())
                    }
                    None => (
                        "atlas_doc_format",
                        serde_json::to_string(&markdown_to_adf(&patch.body_markdown))
                            .context("Failed to serialize ADF")?,
                    ),
                };
                Ok(json!({
                    "id": page_id,
                    "status": "current",
                    "title": patch.title,
                    "body": {
                        "representation": representation,
                        "value": body_value,
                    },
                    "version": {
                        "number": next_version,
                        "message": version_message,
                    }
                }))
            }
            DeploymentKind::DataCenter => {
                let storage_html = match patch.body_raw_passthrough.as_deref() {
                    Some(raw) => raw.to_string(),
                    None => markdown_to_storage_xhtml(&patch.body_markdown),
                };
                Ok(json!({
                    "id": page_id,
                    "type": "page",
                    "title": patch.title,
                    "version": {
                        "number": next_version,
                        "message": version_message,
                    },
                    "body": {
                        "storage": {
                            "value": storage_html,
                            "representation": "storage",
                        }
                    }
                }))
            }
        }
    }

    pub async fn delete_page(&self, page_id: &str) -> Result<()> {
        let conf_root = self.require_confluence_root()?;
        let encoded_id = urlencoding::encode(page_id.trim());
        let url = match self.deployment() {
            DeploymentKind::Cloud => format!("{conf_root}/api/v2/pages/{encoded_id}"),
            DeploymentKind::DataCenter => format!("{conf_root}/rest/api/content/{encoded_id}"),
        };
        self.delete_req(&url).await
    }

    pub async fn move_page(
        &self,
        page_id: &str,
        parent_id: &str,
        prev_version: Option<i32>,
    ) -> Result<PageSummary> {
        let (page_id, parent_id) = (page_id.trim(), parent_id.trim());
        if page_id.is_empty() || parent_id.is_empty() || page_id == parent_id {
            bail!("provide a page ID and a different parent page ID");
        }
        if prev_version.is_some_and(|version| version <= 0) {
            bail!("prev_version must be positive");
        }
        let conf_root = self.require_confluence_root()?;
        let page = urlencoding::encode(page_id);
        let parent = urlencoding::encode(parent_id);
        match self.deployment() {
            DeploymentKind::Cloud => {
                let current = self.get_page_revision(page_id).await?;
                if let Some(expected) = prev_version {
                    check_page_base_version(expected, current.version_number)?;
                }
                if current.parent_id.as_deref() == Some(parent_id) {
                    return Ok(current);
                }
                self.put_without_body(&format!(
                    "{conf_root}/rest/api/content/{page}/move/append/{parent}"
                ))
                .await?;
            }
            DeploymentKind::DataCenter => {
                let expected = prev_version.context(
                    "provide the current prev_version for a Confluence Data Center move",
                )?;
                let url = format!("{conf_root}/rest/api/content/{page}");
                let source: Value = self
                    .get_json(&format!("{url}?expand=version,space,ancestors"))
                    .await?;
                if source["type"] != "page" {
                    bail!("Confluence Data Center move requires a page as the source");
                }
                validate_source_version(&source)?;
                let current = parse_dc_page_summary(&source, &conf_root);
                check_page_base_version(expected, current.version_number)?;
                if current.parent_id.as_deref() == Some(parent_id) {
                    return Ok(current);
                }
                let target = self.get_page_revision(parent_id).await?;
                if current.space_key.is_empty() || target.space_key != current.space_key {
                    bail!(
                        "Confluence Data Center page moves require a parent in the current space"
                    );
                }
                let next = current
                    .version_number
                    .checked_add(1)
                    .context("page version exceeds supported range")?;
                self.put_json_empty(
                    &url,
                    &json!({
                        "id": page_id, "type": "page", "title": current.title,
                        "space": {"key": current.space_key},
                        "ancestors": [{"id": parent_id}],
                        "version": {"number": next}
                    }),
                )
                .await?;
            }
        }
        let after = self
            .get_page_revision(page_id)
            .await
            .context("Confluence accepted the page move. Reading it back failed")?;
        if after.parent_id.as_deref() != Some(parent_id) {
            bail!("Confluence accepted the page move. The read did not confirm parent {parent_id}");
        }
        Ok(after)
    }

    pub async fn add_page_labels(&self, page_id: &str, labels: &[String]) -> Result<Vec<String>> {
        let mut seen = HashSet::new();
        if labels.is_empty() {
            bail!("provide at least one label");
        }
        let names: Vec<_> = labels
            .iter()
            .map(|label| validate_page_label(label))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter(|name| seen.insert(name.to_ascii_lowercase()))
            .map(str::to_owned)
            .collect();
        let url = self.page_label_url(page_id)?;
        let body: Vec<_> = names
            .iter()
            .map(|name| json!({"prefix": "global", "name": name}))
            .collect();
        self.post_json_empty(&url, &body).await?;
        Ok(names)
    }

    pub async fn remove_page_label(&self, page_id: &str, label: &str) -> Result<()> {
        let label = urlencoding::encode(validate_page_label(label)?);
        let url = self.page_label_url(page_id)?;
        self.delete_req(&format!("{url}?name={label}")).await
    }

    fn page_label_url(&self, page_id: &str) -> Result<String> {
        if page_id.trim().is_empty() {
            bail!("page ID must not be empty");
        }
        let root = self.require_confluence_root()?;
        let page = urlencoding::encode(page_id.trim());
        Ok(format!("{root}/rest/api/content/{page}/label"))
    }
}
