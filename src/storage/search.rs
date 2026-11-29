//! Cross-product unified FTS5 + LIKE search across cached Jira issues and Confluence pages.

use anyhow::Result;

use crate::models::{FederatedSearchHit, UnifiedSearchHit};

use super::Storage;

impl Storage {
    pub fn unified_search_scoped(
        &self,
        query: &str,
        site_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, UnifiedSearchHit)>> {
        if query.trim().is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let mut hits = self.search_issues_scoped(query, site_id, limit)?;
        hits.extend(self.search_pages_scoped(query, site_id, limit)?);
        hits.sort_by(|a, b| compare_unified_hits(&a.0, &a.1, &b.0, &b.1));
        hits.truncate(limit);
        Ok(hits)
    }

    pub fn search_unified(&self, query: &str, limit: usize) -> Result<Vec<UnifiedSearchHit>> {
        let scoped = self.unified_search_scoped(query, None, limit)?;
        Ok(scoped.into_iter().map(|(_, hit)| hit).collect())
    }
}

fn parse_unified_timestamp_millis(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(trimmed)
        .or_else(|_| chrono::DateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .or_else(|_| chrono::DateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S%z"))
        .ok()
        .map(|dt| dt.timestamp_millis())
}

pub(crate) fn compare_unified_hits(
    site_a: &str,
    hit_a: &UnifiedSearchHit,
    site_b: &str,
    hit_b: &UnifiedSearchHit,
) -> std::cmp::Ordering {
    let time_ord = match (
        parse_unified_timestamp_millis(&hit_a.updated_at),
        parse_unified_timestamp_millis(&hit_b.updated_at),
    ) {
        (Some(a), Some(b)) => b.cmp(&a),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => hit_b.updated_at.trim().cmp(hit_a.updated_at.trim()),
    };
    time_ord
        .then_with(|| site_a.cmp(site_b))
        .then_with(|| hit_a.id_or_key.cmp(&hit_b.id_or_key))
}

pub(crate) fn sort_federated_hits(hits: &mut [FederatedSearchHit]) {
    hits.sort_by(|a, b| compare_unified_hits(&a.site_id, &a.hit, &b.site_id, &b.hit));
}
