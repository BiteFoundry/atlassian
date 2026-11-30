use std::collections::HashSet;

use anyhow::{bail, Result};
use serde_json::Value;

use crate::{
    atlassian::{
        client::{first_nonempty_str, next_link_page_state, AnonymousSignal},
        AtlassianClient,
    },
    config::DeploymentKind,
    models::{parse_offset_cursor, ListPage, PageSummary, SpaceSummary, UserSummary},
};

use super::parse::{parse_cloud_page_summary, parse_dc_page_summary, parse_space_summary};

impl AtlassianClient {
    pub async fn list_spaces_page(
        &self,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<ListPage<SpaceSummary>> {
        let lim = limit.clamp(1, 250);
        let cloud = self.deployment() == DeploymentKind::Cloud;
        let start = if cloud {
            0
        } else {
            parse_offset_cursor(cursor).map_err(anyhow::Error::msg)?
        };
        let conf_root = self.require_confluence_root()?;

        let url = match self.deployment() {
            DeploymentKind::Cloud => {
                let mut u = format!("{conf_root}/api/v2/spaces?limit={lim}");
                if let Some(c) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
                    u.push_str("&cursor=");
                    u.push_str(&urlencoding::encode(c));
                }
                u
            }
            DeploymentKind::DataCenter => {
                let mut u = format!(
                    "{conf_root}/rest/api/space?limit={lim}&expand=description.plain,homepage"
                );
                if start > 0 {
                    u.push_str(&format!("&start={start}"));
                }
                u
            }
        };

        let val: Value = self.get_json(&url).await?;
        let arr = val
            .get("results")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let spaces: Vec<SpaceSummary> = arr
            .iter()
            .map(|s| parse_space_summary(s, &conf_root))
            .collect();
        if let Ok(mut cache) = self.space_id_cache.write() {
            for s in &spaces {
                if !s.key.trim().is_empty() && !s.id.trim().is_empty() {
                    cache.insert(s.key.to_ascii_lowercase(), (s.id.clone(), s.key.clone()));
                }
            }
        }
        let (has_more, next_cursor) = next_link_page_state(&val, cloud, start, spaces.len());
        Ok(ListPage {
            items: spaces,
            has_more,
            next_cursor,
        })
    }

    pub async fn list_spaces(&self, limit: usize) -> Result<Vec<SpaceSummary>> {
        Ok(self.list_spaces_page(limit, None).await?.items)
    }

    pub async fn list_space_root_pages_page(
        &self,
        space_id_or_key: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<ListPage<PageSummary>> {
        let lim = limit.clamp(1, 250);
        let input = space_id_or_key.trim();
        if input.is_empty() {
            bail!("Please provide a Confluence space key or ID.");
        }

        match self.deployment() {
            DeploymentKind::Cloud => {
                let conf_root = self.require_confluence_root()?;
                let (space_id, known_key) = self.resolve_cloud_space_id(input).await?;
                let encoded_id = urlencoding::encode(&space_id);
                let mut url =
                    format!("{conf_root}/api/v2/spaces/{encoded_id}/pages?depth=root&limit={lim}");
                if let Some(c) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
                    url.push_str("&cursor=");
                    url.push_str(&urlencoding::encode(c));
                }
                let val: Value = self.get_json(&url).await?;
                let arr = val
                    .get("results")
                    .and_then(|v| v.as_array())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let got = arr.len();

                let items: Vec<PageSummary> = arr
                    .iter()
                    .map(|p| {
                        let mut summary = parse_cloud_page_summary(p, &conf_root);
                        if summary.space_key.is_empty() {
                            if let Some(ref k) = known_key {
                                summary.space_key = k.clone();
                            }
                        }
                        summary
                    })
                    .filter(|p| p.parent_id.is_none())
                    .collect();
                let (has_more, next_cursor) = next_link_page_state(&val, true, 0, got);
                Ok(ListPage {
                    items,
                    has_more,
                    next_cursor,
                })
            }
            DeploymentKind::DataCenter => {
                let start = parse_offset_cursor(cursor).map_err(anyhow::Error::msg)?;
                let conf_root = self.require_confluence_root()?;
                let encoded_key = urlencoding::encode(input);
                let mut url = format!(
                    "{conf_root}/rest/api/space/{encoded_key}/content/page?depth=root&limit={lim}&expand=version,space,children.page"
                );
                if start > 0 {
                    url.push_str(&format!("&start={start}"));
                }
                let val: Value = self.get_json(&url).await?;
                let arr = val
                    .get("results")
                    .or_else(|| val.get("page").and_then(|p| p.get("results")))
                    .and_then(|v| v.as_array())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let got = arr.len();

                let items: Vec<PageSummary> = arr
                    .iter()
                    .map(|p| {
                        let mut summary = parse_dc_page_summary(p, &conf_root);
                        if summary.space_key.is_empty() {
                            summary.space_key = input.to_string();
                        }
                        summary
                    })
                    .collect();
                let (has_more, next_cursor) = next_link_page_state(&val, false, start, got);
                Ok(ListPage {
                    items,
                    has_more,
                    next_cursor,
                })
            }
        }
    }

    pub async fn list_space_root_pages(
        &self,
        space_id_or_key: &str,
        limit: usize,
    ) -> Result<Vec<PageSummary>> {
        Ok(self
            .list_space_root_pages_page(space_id_or_key, limit, None)
            .await?
            .items)
    }

    pub async fn list_child_pages_page(
        &self,
        page_id: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<ListPage<PageSummary>> {
        let lim = limit.clamp(1, 250);
        let parent_id = page_id.trim();
        let encoded_id = urlencoding::encode(parent_id);

        match self.deployment() {
            DeploymentKind::Cloud => {
                let conf_root = self.require_confluence_root()?;
                let mut url = format!("{conf_root}/api/v2/pages/{encoded_id}/children?limit={lim}");
                if let Some(c) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
                    url.push_str("&cursor=");
                    url.push_str(&urlencoding::encode(c));
                }
                let val: Value = self.get_json(&url).await?;
                let arr = val
                    .get("results")
                    .and_then(|v| v.as_array())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let got = arr.len();
                let items: Vec<PageSummary> = arr
                    .iter()
                    .map(|p| {
                        let mut summary = parse_cloud_page_summary(p, &conf_root);
                        if summary
                            .parent_id
                            .as_deref()
                            .map(str::trim)
                            .unwrap_or("")
                            .is_empty()
                        {
                            summary.parent_id = Some(parent_id.to_string());
                        }
                        if summary.space_key.trim().is_empty()
                            && !summary.space_id.trim().is_empty()
                        {
                            if let Ok(cache) = self.space_id_cache.read() {
                                if let Some((_, key)) =
                                    cache.values().find(|(id, _)| id == summary.space_id.trim())
                                {
                                    summary.space_key = key.clone();
                                }
                            }
                        }
                        summary
                    })
                    .collect();
                let (has_more, next_cursor) = next_link_page_state(&val, true, 0, got);
                Ok(ListPage {
                    items,
                    has_more,
                    next_cursor,
                })
            }
            DeploymentKind::DataCenter => {
                let start = parse_offset_cursor(cursor).map_err(anyhow::Error::msg)?;
                let conf_root = self.require_confluence_root()?;
                let mut url = format!(
                    "{conf_root}/rest/api/content/{encoded_id}/child/page?limit={lim}&expand=version,space,children.page"
                );
                if start > 0 {
                    url.push_str(&format!("&start={start}"));
                }
                let val: Value = self.get_json(&url).await?;
                let arr = val
                    .get("results")
                    .and_then(|v| v.as_array())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let got = arr.len();
                let items: Vec<PageSummary> = arr
                    .iter()
                    .map(|p| {
                        let mut summary = parse_dc_page_summary(p, &conf_root);
                        if summary
                            .parent_id
                            .as_deref()
                            .map(str::trim)
                            .unwrap_or("")
                            .is_empty()
                        {
                            summary.parent_id = Some(parent_id.to_string());
                        }
                        summary
                    })
                    .collect();
                let (has_more, next_cursor) = next_link_page_state(&val, false, start, got);
                Ok(ListPage {
                    items,
                    has_more,
                    next_cursor,
                })
            }
        }
    }

    pub async fn list_child_pages(&self, page_id: &str) -> Result<Vec<PageSummary>> {
        Ok(self.list_child_pages_page(page_id, 100, None).await?.items)
    }

    /// The user the Confluence credential belongs to ("{conf_root}/rest/api/user/current";
    /// for Cloud the root already ends in "/wiki"). An anonymous or empty answer is
    /// reported as the 401-style anonymous error, never as a user.
    pub async fn get_confluence_current_user(&self) -> Result<UserSummary> {
        let conf_root = self.require_confluence_root()?;
        let url = format!("{conf_root}/rest/api/user/current");
        let val: Value = self.get_json(&url).await?;
        // Cloud has only accountId; on Data Center the username is the id (as for Jira).
        let id = first_nonempty_str(&val, &["accountId", "username", "userKey"]);
        let username = first_nonempty_str(&val, &["username"]);
        let display_name = first_nonempty_str(&val, &["displayName", "publicName", "username"]);
        let is_anonymous_type = val
            .get("type")
            .and_then(|v| v.as_str())
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("anonymous"));
        if is_anonymous_type || (id.is_empty() && username.is_empty() && display_name.is_empty()) {
            return Err(self.anonymous_error(
                &self.resolve_api_url(&url),
                &AnonymousSignal::AnonymousPayload,
            ));
        }
        let email = val
            .get("email")
            .or_else(|| val.get("emailAddress"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Ok(UserSummary {
            id,
            display_name,
            email,
            avatar_url: None,
            active: true,
        })
    }

    pub(super) async fn resolve_cloud_space_id(
        &self,
        space_id_or_key: &str,
    ) -> Result<(String, Option<String>)> {
        let trimmed = space_id_or_key.trim();
        if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
            return Ok((trimmed.to_string(), None));
        }
        if let Ok(cache) = self.space_id_cache.read() {
            if let Some((id, key)) = cache.get(&trimmed.to_ascii_lowercase()) {
                return Ok((id.clone(), Some(key.clone())));
            }
        }
        let mut cursor: Option<String> = None;
        let mut seen = HashSet::new();
        loop {
            let page = self.list_spaces_page(250, cursor.as_deref()).await?;
            if let Some(found) = page
                .items
                .iter()
                .find(|s| s.key.eq_ignore_ascii_case(trimmed) || s.id == trimmed)
            {
                return Ok((found.id.clone(), Some(found.key.clone())));
            }
            let mut added = 0usize;
            for space in &page.items {
                if seen.insert(space.id.clone()) {
                    added += 1;
                }
            }
            if added == 0 {
                break;
            }
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        bail!("Confluence space '{}' not found.", trimmed)
    }
}
