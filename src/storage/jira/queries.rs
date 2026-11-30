use std::collections::HashMap;

use anyhow::Result;
use rusqlite::params;

use crate::{
    models::IssueSummary,
    storage::{
        db::{escape_like, DEFAULT_SITE_ID},
        Storage,
    },
};

use super::issues::map_issue_summary_row;

/// Conditions for an offline issue list. Rows are matched before the limit is applied, so the
/// limit counts matching issues, not scanned rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IssueListFilter<'a> {
    /// Exact project key.
    pub project: Option<&'a str>,
    /// Case-insensitive substring of the status name.
    pub status_contains: Option<&'a str>,
    /// Cloud account ID or Data Center username of the assignee.
    pub assignee_id: Option<&'a str>,
    /// Skip issues whose status category is Done.
    pub open_only: bool,
}

impl Storage {
    pub fn list_issues(
        &self,
        project_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<IssueSummary>> {
        self.list_issues_for_site(DEFAULT_SITE_ID, project_key, limit)
    }

    pub fn list_issues_for_site(
        &self,
        site_id: &str,
        project_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<IssueSummary>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.read_conn()?;
        if let Some(pk) = project_key {
            let mut stmt = conn.prepare_cached(
                "
                SELECT
                    id, key, project_key, summary, status_json, priority_json,
                    issue_type_json, assignee_json, reporter_json, parent_key,
                    parent_summary, labels_json, story_points, sprint_id,
                    sprint_name, comment_count, attachment_count, created_at,
                    updated_at, web_url
                FROM issues
                WHERE site_id = ?1 AND project_key = ?2
                ORDER BY updated_at DESC, key ASC
                LIMIT ?3
                ",
            )?;
            let rows = stmt.query_map(params![site_id, pk, limit as i64], |row| {
                map_issue_summary_row(row, 0)
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        } else {
            let mut stmt = conn.prepare_cached(
                "
                SELECT
                    id, key, project_key, summary, status_json, priority_json,
                    issue_type_json, assignee_json, reporter_json, parent_key,
                    parent_summary, labels_json, story_points, sprint_id,
                    sprint_name, comment_count, attachment_count, created_at,
                    updated_at, web_url
                FROM issues
                WHERE site_id = ?1
                ORDER BY updated_at DESC, key ASC
                LIMIT ?2
                ",
            )?;
            let rows = stmt.query_map(params![site_id, limit as i64], |row| {
                map_issue_summary_row(row, 0)
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        }
    }

    pub fn count_issues_for_site(&self, site_id: &str, project_key: Option<&str>) -> Result<usize> {
        let conn = self.read_conn()?;
        let count: i64 = if let Some(pk) = project_key {
            conn.prepare_cached(
                "SELECT COUNT(*) FROM issues WHERE site_id = ?1 AND project_key = ?2",
            )?
            .query_row(params![site_id, pk], |row| row.get(0))?
        } else {
            conn.prepare_cached("SELECT COUNT(*) FROM issues WHERE site_id = ?1")?
                .query_row([site_id], |row| row.get(0))?
        };
        Ok(count.max(0) as usize)
    }

    /// Cached issues of a site that match `filter`, newest first, at most `limit` of them.
    pub fn list_issues_filtered_for_site(
        &self,
        site_id: &str,
        filter: &IssueListFilter<'_>,
        limit: usize,
    ) -> Result<Vec<IssueSummary>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let status_needle = filter
            .status_contains
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        let ascii_status_like = status_needle
            .as_deref()
            .filter(|s| s.is_ascii())
            .map(|s| format!("%{}%", escape_like(s)));
        let open_flag: i32 = if filter.open_only { 1 } else { 0 };
        let conn = self.read_conn()?;
        if status_needle.is_none() || ascii_status_like.is_some() {
            let mut stmt = conn.prepare_cached(
                "
                SELECT
                    id, key, project_key, summary, status_json, priority_json,
                    issue_type_json, assignee_json, reporter_json, parent_key,
                    parent_summary, labels_json, story_points, sprint_id,
                    sprint_name, comment_count, attachment_count, created_at,
                    updated_at, web_url
                FROM issues
                WHERE site_id = ?1
                  AND (?2 IS NULL OR project_key = ?2)
                  AND (?3 IS NULL OR LOWER(COALESCE(json_extract(status_json, '$.name'), '')) LIKE ?3 ESCAPE '\\')
                  AND (?4 IS NULL OR json_extract(assignee_json, '$.id') = ?4)
                  AND (?5 = 0 OR COALESCE(json_extract(status_json, '$.category'), '') != 'done')
                ORDER BY updated_at DESC, key ASC
                LIMIT ?6
                ",
            )?;
            let rows = stmt.query_map(
                params![
                    site_id,
                    filter.project,
                    ascii_status_like,
                    filter.assignee_id,
                    open_flag,
                    limit.min(i64::MAX as usize) as i64,
                ],
                |row| map_issue_summary_row(row, 0),
            )?;
            return Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        }

        let needle = status_needle.as_deref().unwrap_or("");
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                id, key, project_key, summary, status_json, priority_json,
                issue_type_json, assignee_json, reporter_json, parent_key,
                parent_summary, labels_json, story_points, sprint_id,
                sprint_name, comment_count, attachment_count, created_at,
                updated_at, web_url
            FROM issues
            WHERE site_id = ?1
              AND (?2 IS NULL OR project_key = ?2)
              AND (?3 IS NULL OR json_extract(assignee_json, '$.id') = ?3)
              AND (?4 = 0 OR COALESCE(json_extract(status_json, '$.category'), '') != 'done')
            ORDER BY updated_at DESC, key ASC
            ",
        )?;
        let mut rows = stmt.query(params![
            site_id,
            filter.project,
            filter.assignee_id,
            open_flag
        ])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let issue = map_issue_summary_row(row, 0)?;
            if issue.status.name.to_lowercase().contains(needle) {
                out.push(issue);
                if out.len() == limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Number of cached issues of a site that match `filter`, ignoring any limit.
    pub fn count_issues_filtered_for_site(
        &self,
        site_id: &str,
        filter: &IssueListFilter<'_>,
    ) -> Result<usize> {
        let status_needle = filter
            .status_contains
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        if status_needle.is_none() && filter.assignee_id.is_none() && !filter.open_only {
            return self.count_issues_for_site(site_id, filter.project);
        }
        let open_flag: i32 = if filter.open_only { 1 } else { 0 };
        let conn = self.read_conn()?;
        if let Some(needle) = status_needle.as_deref() {
            if needle.is_ascii() {
                let like_pat = format!("%{}%", escape_like(needle));
                let count: i64 = conn
                    .prepare_cached(
                        "
                        SELECT COUNT(*)
                        FROM issues
                        WHERE site_id = ?1
                          AND (?2 IS NULL OR project_key = ?2)
                          AND LOWER(COALESCE(json_extract(status_json, '$.name'), '')) LIKE ?3 ESCAPE '\\'
                          AND (?4 IS NULL OR json_extract(assignee_json, '$.id') = ?4)
                          AND (?5 = 0 OR COALESCE(json_extract(status_json, '$.category'), '') != 'done')
                        ",
                    )?
                    .query_row(
                        params![site_id, filter.project, like_pat, filter.assignee_id, open_flag],
                        |row| row.get(0),
                    )?;
                return Ok(count.max(0) as usize);
            }
            let mut stmt = conn.prepare_cached(
                "
                SELECT COALESCE(json_extract(status_json, '$.name'), '')
                FROM issues
                WHERE site_id = ?1
                  AND (?2 IS NULL OR project_key = ?2)
                  AND (?3 IS NULL OR json_extract(assignee_json, '$.id') = ?3)
                  AND (?4 = 0 OR COALESCE(json_extract(status_json, '$.category'), '') != 'done')
                ",
            )?;
            let mut rows = stmt.query(params![
                site_id,
                filter.project,
                filter.assignee_id,
                open_flag
            ])?;
            let mut count = 0usize;
            while let Some(row) = rows.next()? {
                let status_name: String = row.get(0)?;
                if status_name.to_lowercase().contains(needle) {
                    count += 1;
                }
            }
            return Ok(count);
        }

        let count: i64 = conn
            .prepare_cached(
                "
                SELECT COUNT(*)
                FROM issues
                WHERE site_id = ?1
                  AND (?2 IS NULL OR project_key = ?2)
                  AND (?3 IS NULL OR json_extract(assignee_json, '$.id') = ?3)
                  AND (?4 = 0 OR COALESCE(json_extract(status_json, '$.category'), '') != 'done')
                ",
            )?
            .query_row(
                params![site_id, filter.project, filter.assignee_id, open_flag],
                |row| row.get(0),
            )?;
        Ok(count.max(0) as usize)
    }

    pub fn list_issues_all_sites(
        &self,
        project_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, IssueSummary)>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.read_conn()?;
        if let Some(pk) = project_key {
            let mut stmt = conn.prepare_cached(
                "
                SELECT
                    site_id,
                    id, key, project_key, summary, status_json, priority_json,
                    issue_type_json, assignee_json, reporter_json, parent_key,
                    parent_summary, labels_json, story_points, sprint_id,
                    sprint_name, comment_count, attachment_count, created_at,
                    updated_at, web_url
                FROM issues
                WHERE project_key = ?1
                ORDER BY updated_at DESC, site_id ASC, key ASC
                LIMIT ?2
                ",
            )?;
            let rows = stmt.query_map(params![pk, limit as i64], |row| {
                let site_id: String = row.get(0)?;
                let issue = map_issue_summary_row(row, 1)?;
                Ok((site_id, issue))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        } else {
            let mut stmt = conn.prepare_cached(
                "
                SELECT
                    site_id,
                    id, key, project_key, summary, status_json, priority_json,
                    issue_type_json, assignee_json, reporter_json, parent_key,
                    parent_summary, labels_json, story_points, sprint_id,
                    sprint_name, comment_count, attachment_count, created_at,
                    updated_at, web_url
                FROM issues
                ORDER BY updated_at DESC, site_id ASC, key ASC
                LIMIT ?1
                ",
            )?;
            let rows = stmt.query_map(params![limit as i64], |row| {
                let site_id: String = row.get(0)?;
                let issue = map_issue_summary_row(row, 1)?;
                Ok((site_id, issue))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        }
    }

    /// Federated "My Work" feed across all enabled sites: open issues (statusCategory != Done),
    /// ordered most-recently-updated first.
    pub fn list_my_work_all_sites(&self, limit: usize) -> Result<Vec<(String, IssueSummary)>> {
        self.query_my_work(None, None, limit)
    }

    /// Federated "My Work" feed across all enabled sites with per-site assignee filtering:
    /// whenever `me_ids` contains an account ID for a site (case-insensitive site key),
    /// only open issues assigned to that account are returned for that site.
    pub fn list_my_work_all_sites_for_users(
        &self,
        me_ids: &HashMap<String, String>,
        limit: usize,
    ) -> Result<Vec<(String, IssueSummary)>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let normalized: HashMap<String, &str> = me_ids
            .iter()
            .filter_map(|(sid, uid)| {
                let s = sid.trim().to_ascii_lowercase();
                let u = uid.trim();
                (!s.is_empty() && !u.is_empty()).then_some((s, u))
            })
            .collect();
        if normalized.is_empty() {
            return self.query_my_work(None, None, limit);
        }
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                i.site_id,
                i.id, i.key, i.project_key, i.summary, i.status_json, i.priority_json,
                i.issue_type_json, i.assignee_json, i.reporter_json, i.parent_key,
                i.parent_summary, i.labels_json, i.story_points, i.sprint_id,
                i.sprint_name, i.comment_count, i.attachment_count, i.created_at,
                i.updated_at, i.web_url
            FROM issues i
            WHERE COALESCE(json_extract(i.status_json, '$.category'), '') != 'done'
              AND NOT EXISTS (
                  SELECT 1 FROM sites s WHERE s.site_id = i.site_id AND s.enabled = 0
              )
            ORDER BY i.updated_at DESC, i.site_id ASC, i.key ASC
            ",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let site_id: String = row.get(0)?;
            let issue = map_issue_summary_row(row, 1)?;
            let allowed = match normalized.get(&site_id.trim().to_ascii_lowercase()) {
                Some(&me_id) => issue
                    .assignee
                    .as_ref()
                    .is_some_and(|u| u.id.eq_ignore_ascii_case(me_id)),
                None => true,
            };
            if allowed {
                out.push((site_id, issue));
                if out.len() == limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Open (non-Done) issues of one site for the My Work seed. With `me_id`
    /// only issues assigned to that account are returned; the assignee filter
    /// runs in SQL so it applies before `LIMIT`.
    pub fn list_my_work_for_site(
        &self,
        site_id: &str,
        me_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<IssueSummary>> {
        Ok(self
            .query_my_work(Some(site_id), me_id, limit)?
            .into_iter()
            .map(|(_, issue)| issue)
            .collect())
    }

    fn query_my_work(
        &self,
        site_id: Option<&str>,
        me_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, IssueSummary)>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let me_id = me_id.map(str::trim).filter(|s| !s.is_empty());
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                i.site_id,
                i.id, i.key, i.project_key, i.summary, i.status_json, i.priority_json,
                i.issue_type_json, i.assignee_json, i.reporter_json, i.parent_key,
                i.parent_summary, i.labels_json, i.story_points, i.sprint_id,
                i.sprint_name, i.comment_count, i.attachment_count, i.created_at,
                i.updated_at, i.web_url
            FROM issues i
            WHERE COALESCE(json_extract(i.status_json, '$.category'), '') != 'done'
              AND NOT EXISTS (
                  SELECT 1 FROM sites s WHERE s.site_id = i.site_id AND s.enabled = 0
              )
              AND (?2 IS NULL OR i.site_id = ?2)
              AND (?3 IS NULL OR json_extract(i.assignee_json, '$.id') = ?3)
            ORDER BY i.updated_at DESC, i.site_id ASC, i.key ASC
            LIMIT ?1
            ",
        )?;
        let rows = stmt.query_map(params![limit as i64, site_id, me_id], |row| {
            let site_id: String = row.get(0)?;
            let issue = map_issue_summary_row(row, 1)?;
            Ok((site_id, issue))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}
