use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::{
    adf::{markdown_to_adf, markdown_to_storage_xhtml},
    atlassian::{
        client::{first_nonempty_str, join_url, next_link_page_state},
        AtlassianClient,
    },
    config::DeploymentKind,
    models::{parse_offset_cursor, ConfluenceComment, ListPage, PageSummary},
};

use super::parse::{extract_space_key_from_webui, parse_confluence_comment, parse_dc_page_summary};

impl AtlassianClient {
    /// First page of a page's footer comments and whether more exist (single request, used
    /// on the page-detail hot path).
    pub async fn list_page_comments_page(
        &self,
        page_id: &str,
    ) -> Result<(Vec<ConfluenceComment>, bool)> {
        let page = self.list_page_comments_cursor_page(page_id, None).await?;
        let has_more = page.has_more == Some(true);
        Ok((page.items, has_more))
    }

    /// One page of a page's footer comments, starting at "cursor".
    pub async fn list_page_comments_cursor_page(
        &self,
        page_id: &str,
        cursor: Option<&str>,
    ) -> Result<ListPage<ConfluenceComment>> {
        let conf_root = self.require_confluence_root()?;
        let encoded_id = urlencoding::encode(page_id.trim());
        let cloud = self.deployment() == DeploymentKind::Cloud;
        let mut start = 0usize;
        let url = if cloud {
            let mut url = format!(
                "{conf_root}/api/v2/pages/{encoded_id}/footer-comments?body-format=atlas_doc_format&limit=100"
            );
            if let Some(c) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
                url.push_str("&cursor=");
                url.push_str(&urlencoding::encode(c));
            }
            url
        } else {
            start = parse_offset_cursor(cursor).map_err(anyhow::Error::msg)?;
            let mut url = format!(
                "{conf_root}/rest/api/content/{encoded_id}/child/comment?expand=body.storage,version&limit=100"
            );
            if start > 0 {
                url.push_str(&format!("&start={start}"));
            }
            url
        };
        let val: Value = self.get_json(&url).await?;
        let arr = val
            .get("results")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let items: Vec<ConfluenceComment> = arr
            .iter()
            .map(|c| parse_confluence_comment(c, page_id))
            .collect();
        let (has_more, next_cursor) = next_link_page_state(&val, cloud, start, arr.len());
        Ok(ListPage {
            items,
            has_more,
            next_cursor,
        })
    }

    pub async fn add_page_comment(
        &self,
        page_id: &str,
        body_markdown: &str,
    ) -> Result<ConfluenceComment> {
        let conf_root = self.require_confluence_root()?;
        let page_id = page_id.trim();

        let resp: Value = match self.deployment() {
            DeploymentKind::Cloud => {
                let adf_str = serde_json::to_string(&markdown_to_adf(body_markdown))
                    .context("Failed to serialize ADF")?;
                let url = format!("{conf_root}/api/v2/footer-comments");
                let payload = json!({
                    "pageId": page_id,
                    "body": {
                        "representation": "atlas_doc_format",
                        "value": adf_str,
                    }
                });
                self.post_json(&url, &payload).await?
            }
            DeploymentKind::DataCenter => {
                let url = format!("{conf_root}/rest/api/content");
                let payload = json!({
                    "type": "comment",
                    "container": {
                        "id": page_id,
                        "type": "page",
                    },
                    "body": {
                        "storage": {
                            "value": markdown_to_storage_xhtml(body_markdown),
                            "representation": "storage",
                        }
                    }
                });
                self.post_json(&url, &payload).await?
            }
        };

        Ok(parse_confluence_comment(&resp, page_id))
    }

    pub async fn search_confluence_cql(&self, cql: &str, limit: usize) -> Result<Vec<PageSummary>> {
        let conf_root = self.require_confluence_root()?;
        let lim = limit.clamp(1, 100);
        let encoded_cql = urlencoding::encode(cql.trim());

        match self.deployment() {
            DeploymentKind::Cloud => {
                let url = format!("{conf_root}/rest/api/search?cql={encoded_cql}&limit={lim}");
                let val: Value = self.get_json(&url).await?;
                let arr = val
                    .get("results")
                    .and_then(|v| v.as_array())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);

                let mut out = Vec::new();
                for item in arr {
                    let content = item.get("content").unwrap_or(item);
                    let kind = content
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("page");
                    if !matches!(kind, "page" | "blogpost" | "") {
                        continue;
                    }
                    let mut summary = parse_dc_page_summary(content, &conf_root);
                    if summary.title.is_empty() {
                        summary.title = first_nonempty_str(item, &["title"]);
                    }
                    if summary.web_url.is_empty() {
                        let raw_url = first_nonempty_str(item, &["url"]);
                        summary.web_url = join_url(&conf_root, &raw_url);
                    }
                    if summary.space_key.is_empty() {
                        summary.space_key = item
                            .get("resultGlobalContainer")
                            .and_then(|c| c.get("displayUrl"))
                            .and_then(|v| v.as_str())
                            .and_then(extract_space_key_from_webui)
                            .or_else(|| extract_space_key_from_webui(&summary.web_url))
                            .unwrap_or_default();
                    }
                    if summary.updated_at.is_empty() {
                        summary.updated_at = first_nonempty_str(item, &["lastModified"]);
                    }
                    if !summary.id.is_empty() || !summary.title.is_empty() {
                        out.push(summary);
                    }
                }
                Ok(out)
            }
            DeploymentKind::DataCenter => {
                let url = format!(
                    "{conf_root}/rest/api/content/search?cql={encoded_cql}&limit={lim}&expand=space,version"
                );
                let val: Value = self.get_json(&url).await?;
                let arr = val
                    .get("results")
                    .and_then(|v| v.as_array())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                Ok(arr
                    .iter()
                    .map(|p| parse_dc_page_summary(p, &conf_root))
                    .collect())
            }
        }
    }
}
