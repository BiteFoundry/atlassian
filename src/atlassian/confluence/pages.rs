use std::collections::{HashMap, HashSet};

use anyhow::Result;
use futures_util::{stream, StreamExt};
use serde_json::Value;

use crate::{
    adf::{blocks_to_markdown, extract_toc, parse_adf_str, parse_storage_xhtml},
    atlassian::{
        body::BodyEditError,
        client::{
            first_nonempty_str, json_id_to_string, next_link_page_state, parse_attachment_item,
        },
        AtlassianClient,
    },
    config::DeploymentKind,
    models::{
        parse_offset_cursor, AttachmentItem, DocBlock, ListPage, PageAncestor, PageDetail,
        PageSummary,
    },
};

use super::{
    parse::{
        extract_linked_issue_keys, parse_cloud_page_summary, parse_dc_page_summary,
        validate_source_version,
    },
    PageSubresourceStatus,
};

#[derive(Clone)]
struct RawAncestor {
    id: String,
    kind: String,
    inline_title: String,
}

fn parse_ancestor_batch(val: &Value) -> Vec<RawAncestor> {
    val.get("results")
        .and_then(|r| r.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let id = json_id_to_string(item.get("id"));
                    let trimmed = id.trim();
                    if trimmed.is_empty() {
                        return None;
                    }
                    let kind = first_nonempty_str(item, &["type"]).to_ascii_lowercase();
                    let inline_title = first_nonempty_str(item, &["title"]);
                    Some(RawAncestor {
                        id: trimmed.to_string(),
                        kind,
                        inline_title,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

impl AtlassianClient {
    /// Lightweight single-request Confluence page revision probe (version, title, updated_at;
    /// excludes body, labels, attachments, and comments).
    pub async fn get_page_revision(&self, page_id: &str) -> Result<PageSummary> {
        let conf_root = self.require_confluence_root()?;
        let encoded_id = urlencoding::encode(page_id.trim());
        match self.deployment() {
            DeploymentKind::Cloud => {
                let url = format!("{conf_root}/api/v2/pages/{encoded_id}");
                let val: Value = self.get_json(&url).await?;
                Ok(parse_cloud_page_summary(&val, &conf_root))
            }
            DeploymentKind::DataCenter => {
                let url = format!(
                    "{conf_root}/rest/api/content/{encoded_id}?expand=version,space,ancestors"
                );
                let val: Value = self.get_json(&url).await?;
                Ok(parse_dc_page_summary(&val, &conf_root))
            }
        }
    }

    /// One page of a Confluence page's attachments.
    pub async fn list_page_attachments_page(
        &self,
        page_id: &str,
        cursor: Option<&str>,
    ) -> Result<ListPage<AttachmentItem>> {
        let conf_root = self.require_confluence_root()?;
        let encoded_id = urlencoding::encode(page_id.trim());
        let cloud = self.deployment() == DeploymentKind::Cloud;
        let mut start = 0usize;
        let url = if cloud {
            let mut url = format!("{conf_root}/api/v2/pages/{encoded_id}/attachments?limit=250");
            if let Some(c) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
                url.push_str("&cursor=");
                url.push_str(&urlencoding::encode(c));
            }
            url
        } else {
            start = parse_offset_cursor(cursor).map_err(anyhow::Error::msg)?;
            let mut url =
                format!("{conf_root}/rest/api/content/{encoded_id}/child/attachment?limit=100");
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
        let items: Vec<AttachmentItem> = arr
            .iter()
            .map(|a| parse_attachment_item(a, &conf_root))
            .collect();
        let (has_more, next_cursor) = next_link_page_state(&val, cloud, start, arr.len());
        Ok(ListPage {
            items,
            has_more,
            next_cursor,
        })
    }

    pub async fn get_page(&self, page_id: &str) -> Result<PageDetail> {
        let (detail, _) = self.get_page_with_meta(page_id).await?;
        Ok(detail)
    }

    pub async fn get_page_with_meta(
        &self,
        page_id: &str,
    ) -> Result<(PageDetail, PageSubresourceStatus)> {
        self.fetch_page(page_id, false, None).await
    }

    /// Fetches full page detail and subresource health, using the site-scoped SQLite cache first
    /// when resolving Cloud ancestor titles.
    pub async fn get_page_with_meta_in_cache(
        &self,
        page_id: &str,
        site_id: &str,
        storage: &crate::storage::Storage,
    ) -> Result<(PageDetail, PageSubresourceStatus)> {
        self.fetch_page(page_id, false, Some((site_id, storage)))
            .await
    }

    pub(super) async fn fetch_page(
        &self,
        page_id: &str,
        require_native_body: bool,
        title_cache: Option<(&str, &crate::storage::Storage)>,
    ) -> Result<(PageDetail, PageSubresourceStatus)> {
        let conf_root = self.require_confluence_root()?;
        let encoded_id = urlencoding::encode(page_id.trim());

        let (mut detail, meta) = match self.deployment() {
            DeploymentKind::Cloud => {
                self.fetch_cloud_page(
                    &conf_root,
                    page_id,
                    &encoded_id,
                    require_native_body,
                    title_cache,
                )
                .await
            }
            DeploymentKind::DataCenter => {
                self.fetch_dc_page(&conf_root, page_id, &encoded_id, require_native_body)
                    .await
            }
        }?;
        if let Some(me) = self.cached_me().or_else(|| {
            let (_, storage) = title_cache?;
            storage.identity_for_site(self.site_id()).ok().flatten()
        }) {
            detail.resolve_authors(&me);
        }
        Ok((detail, meta))
    }

    async fn fetch_cloud_page_body(
        &self,
        conf_root: &str,
        encoded_id: &str,
        require_native_body: bool,
    ) -> Result<(Value, String, String, Vec<DocBlock>)> {
        let adf_url = format!("{conf_root}/api/v2/pages/{encoded_id}?body-format=atlas_doc_format");
        let mut val: Value = self.get_json(&adf_url).await?;
        let mut body_raw = val
            .get("body")
            .and_then(|b| b.get("atlas_doc_format"))
            .and_then(|a| a.get("value"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let (body_representation, blocks) = if !body_raw.trim().is_empty() {
            ("atlas_doc_format".to_string(), parse_adf_str(&body_raw))
        } else {
            let storage_url = format!("{conf_root}/api/v2/pages/{encoded_id}?body-format=storage");
            let storage_val: Value = self.get_json(&storage_url).await?;
            let storage_body = storage_val
                .pointer("/body/storage/value")
                .and_then(Value::as_str);
            if require_native_body && storage_body.is_none() {
                return Err(BodyEditError("Confluence did not return the original body").into());
            }
            body_raw = storage_body.unwrap_or("").to_owned();
            if require_native_body || val.get("title").is_none() {
                val = storage_val;
            }
            ("storage".to_string(), parse_storage_xhtml(&body_raw))
        };

        Ok((val, body_raw, body_representation, blocks))
    }

    async fn fetch_cloud_page(
        &self,
        conf_root: &str,
        page_id: &str,
        encoded_id: &str,
        require_native_body: bool,
        title_cache: Option<(&str, &crate::storage::Storage)>,
    ) -> Result<(PageDetail, PageSubresourceStatus)> {
        let (val, body_raw, body_representation, blocks) = self
            .fetch_cloud_page_body(conf_root, encoded_id, require_native_body)
            .await?;

        let summary = parse_cloud_page_summary(&val, conf_root);
        if require_native_body {
            validate_source_version(&val)?;
        }

        let labels_fut = Box::pin(async {
            match self
                .get_json::<Value>(&format!(
                    "{conf_root}/api/v2/pages/{encoded_id}/labels?limit=250"
                ))
                .await
            {
                Ok(v) => (
                    v.get("results")
                        .and_then(|r| r.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|l| {
                                    l.get("name").and_then(|n| n.as_str()).map(str::to_string)
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    true,
                    v.pointer("/_links/next").and_then(Value::as_str).is_some(),
                ),
                Err(_) => (Vec::new(), false, false),
            }
        });

        let attachments_fut = Box::pin(async {
            match self
                .get_json::<Value>(&format!(
                    "{conf_root}/api/v2/pages/{encoded_id}/attachments?limit=250"
                ))
                .await
            {
                Ok(v) => (
                    v.get("results")
                        .and_then(|r| r.as_array())
                        .map(|arr| {
                            arr.iter()
                                .map(|a| parse_attachment_item(a, conf_root))
                                .collect()
                        })
                        .unwrap_or_default(),
                    true,
                    v.pointer("/_links/next").and_then(Value::as_str).is_some(),
                ),
                Err(_) => (Vec::new(), false, false),
            }
        });

        let comments_fut = Box::pin(async {
            match self.list_page_comments_page(page_id).await {
                Ok((c, more)) => (c, true, more),
                Err(_) => (Vec::new(), false, false),
            }
        });

        let need_ancestors = !require_native_body
            && !summary
                .parent_id
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty();
        let ancestors_fut = Box::pin(async {
            if !need_ancestors {
                (Vec::new(), true)
            } else {
                self.fetch_cloud_page_ancestors(conf_root, page_id.trim(), title_cache)
                    .await
            }
        });

        let (
            (labels, labels_ok, labels_more),
            (attachments, attachments_ok, attachments_more),
            (comments, comments_ok, comments_more),
            (ancestors, ancestors_ok),
        ) = tokio::join!(labels_fut, attachments_fut, comments_fut, ancestors_fut);

        let body_markdown = blocks_to_markdown(&blocks);
        let toc = extract_toc(&blocks);
        let linked_issue_keys = extract_linked_issue_keys(&blocks, &body_raw);
        let mut incomplete = Vec::new();
        if !labels_ok || labels_more {
            incomplete.push("labels".to_string());
        }
        if !attachments_ok || attachments_more {
            incomplete.push("attachments".to_string());
        }
        if !comments_ok || comments_more {
            incomplete.push("comments".to_string());
        }
        if !ancestors_ok {
            incomplete.push("ancestors".to_string());
        }

        Ok((
            PageDetail {
                summary,
                ancestors,
                labels,
                body_raw,
                body_representation,
                body_markdown,
                blocks,
                toc,
                attachments,
                comments,
                linked_issue_keys,
                incomplete,
            },
            PageSubresourceStatus {
                labels_ok,
                attachments_ok,
                comments_ok,
                ancestors_ok,
            },
        ))
    }

    async fn fetch_dc_page(
        &self,
        conf_root: &str,
        page_id: &str,
        encoded_id: &str,
        require_native_body: bool,
    ) -> Result<(PageDetail, PageSubresourceStatus)> {
        let url = format!(
            "{conf_root}/rest/api/content/{encoded_id}?expand=body.storage,version,space,ancestors,metadata.labels,children.attachment"
        );
        let (val_res, comments_res) = tokio::join!(
            Box::pin(self.get_json::<Value>(&url)),
            Box::pin(self.list_page_comments_page(page_id)),
        );
        let val: Value = val_res?;
        let summary = parse_dc_page_summary(&val, conf_root);
        if require_native_body {
            validate_source_version(&val)?;
        }

        let ancestors = val
            .get("ancestors")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|a| PageAncestor {
                        id: json_id_to_string(a.get("id")),
                        title: first_nonempty_str(a, &["title"]),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let labels_more = val
            .pointer("/metadata/labels/_links/next")
            .and_then(Value::as_str)
            .is_some();
        let labels = val
            .get("metadata")
            .and_then(|m| m.get("labels"))
            .and_then(|l| l.get("results"))
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|l| l.get("name").and_then(|n| n.as_str()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let attachments_more = val
            .pointer("/children/attachment/_links/next")
            .and_then(Value::as_str)
            .is_some();
        let attachments = val
            .get("children")
            .and_then(|c| c.get("attachment"))
            .and_then(|a| a.get("results"))
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|a| parse_attachment_item(a, conf_root))
                    .collect()
            })
            .unwrap_or_default();

        let storage_body = val.pointer("/body/storage/value").and_then(Value::as_str);
        if require_native_body && storage_body.is_none() {
            return Err(BodyEditError("Confluence did not return the original body").into());
        }
        let body_raw = storage_body.unwrap_or("").to_owned();
        let blocks = parse_storage_xhtml(&body_raw);
        let body_markdown = blocks_to_markdown(&blocks);
        let toc = extract_toc(&blocks);
        let linked_issue_keys = extract_linked_issue_keys(&blocks, &body_raw);
        let (comments, comments_ok, comments_more) = match comments_res {
            Ok((c, more)) => (c, true, more),
            Err(_) => (Vec::new(), false, false),
        };
        let mut incomplete = Vec::new();
        if labels_more {
            incomplete.push("labels".to_string());
        }
        if attachments_more {
            incomplete.push("attachments".to_string());
        }
        if !comments_ok || comments_more {
            incomplete.push("comments".to_string());
        }

        Ok((
            PageDetail {
                summary,
                ancestors,
                labels,
                body_raw,
                body_representation: "storage".to_string(),
                body_markdown,
                blocks,
                toc,
                attachments,
                comments,
                linked_issue_keys,
                incomplete,
            },
            PageSubresourceStatus {
                labels_ok: true,
                attachments_ok: true,
                comments_ok,
                ancestors_ok: true,
            },
        ))
    }

    async fn fetch_cloud_page_ancestors(
        &self,
        conf_root: &str,
        page_id: &str,
        title_cache: Option<(&str, &crate::storage::Storage)>,
    ) -> (Vec<PageAncestor>, bool) {
        const ANCESTOR_LIMIT: usize = 250;
        const MAX_SEGMENTS: usize = 20;

        let first_url = format!(
            "{conf_root}/api/v2/pages/{}/ancestors?limit={ANCESTOR_LIMIT}",
            urlencoding::encode(page_id)
        );
        let first_val = match self.get_json::<Value>(&first_url).await {
            Ok(v) => v,
            Err(_) => return (Vec::new(), false),
        };
        let mut ordered: Vec<RawAncestor> = parse_ancestor_batch(&first_val);
        let mut last_batch_len = ordered.len();
        let mut complete = true;
        let mut queried_roots: HashSet<String> = HashSet::new();
        queried_roots.insert(page_id.to_string());

        for _ in 0..MAX_SEGMENTS {
            if last_batch_len < ANCESTOR_LIMIT {
                break;
            }
            let Some(head) = ordered.first().cloned() else {
                break;
            };
            if !queried_roots.insert(head.id.clone()) {
                break;
            }
            let seg_url = match head.kind.as_str() {
                "folder" => format!(
                    "{conf_root}/api/v2/folders/{}/ancestors?limit={ANCESTOR_LIMIT}",
                    urlencoding::encode(&head.id)
                ),
                _ => format!(
                    "{conf_root}/api/v2/pages/{}/ancestors?limit={ANCESTOR_LIMIT}",
                    urlencoding::encode(&head.id)
                ),
            };
            match self.get_json::<Value>(&seg_url).await {
                Ok(v) => {
                    let upper = parse_ancestor_batch(&v);
                    last_batch_len = upper.len();
                    if upper.is_empty() {
                        break;
                    }
                    let mut combined = Vec::with_capacity(upper.len() + ordered.len());
                    combined.extend(upper);
                    combined.extend(ordered);
                    ordered = combined;
                }
                Err(_) => {
                    complete = false;
                    break;
                }
            }
        }

        // Deduplicate while preserving top-most -> direct-parent order.
        let mut seen = HashSet::new();
        let mut deduped = Vec::with_capacity(ordered.len());
        for item in ordered {
            if seen.insert(item.id.clone()) {
                deduped.push(item);
            }
        }

        // Resolve titles: inline title -> site-scoped SQLite cache -> lightweight metadata endpoint -> ID fallback.
        let missing_ids: Vec<String> = deduped
            .iter()
            .filter(|a| a.inline_title.is_empty())
            .map(|a| a.id.clone())
            .collect();
        let cached_titles: HashMap<String, String> = match title_cache {
            Some((site_id, storage)) if !missing_ids.is_empty() => storage
                .get_page_titles_for_site(site_id, &missing_ids)
                .unwrap_or_default(),
            _ => HashMap::new(),
        };

        const ANCESTOR_TITLE_CONCURRENCY: usize = 4;
        let to_fetch: Vec<(String, String)> = deduped
            .iter()
            .filter(|item| item.inline_title.is_empty() && !cached_titles.contains_key(&item.id))
            .map(|item| (item.id.clone(), item.kind.clone()))
            .collect();
        let fetched_titles: HashMap<String, String> = if to_fetch.is_empty() {
            HashMap::new()
        } else {
            stream::iter(to_fetch)
                .map(|(id, kind)| async move {
                    let fetched = self.fetch_cloud_ancestor_title(conf_root, &id, &kind).await;
                    (id, fetched)
                })
                .buffer_unordered(ANCESTOR_TITLE_CONCURRENCY)
                .filter_map(|(id, title)| async move { title.map(|t| (id, t)) })
                .collect()
                .await
        };

        let mut ancestors = Vec::with_capacity(deduped.len());
        for item in deduped {
            let title = if !item.inline_title.is_empty() {
                item.inline_title
            } else if let Some(cached) = cached_titles.get(&item.id) {
                cached.clone()
            } else if let Some(fetched) = fetched_titles.get(&item.id) {
                fetched.clone()
            } else {
                item.id.clone()
            };
            ancestors.push(PageAncestor { id: item.id, title });
        }

        (ancestors, complete)
    }

    async fn fetch_cloud_ancestor_title(
        &self,
        conf_root: &str,
        id: &str,
        kind: &str,
    ) -> Option<String> {
        let encoded = urlencoding::encode(id);
        let segment = match kind {
            "folder" => "folders",
            "whiteboard" => "whiteboards",
            "database" => "databases",
            "embed" => "embeds",
            _ => "pages",
        };
        let url = format!("{conf_root}/api/v2/{segment}/{encoded}");
        let val: Value = self.get_json(&url).await.ok()?;
        let title = first_nonempty_str(&val, &["title"]);
        (!title.is_empty()).then_some(title)
    }
}
