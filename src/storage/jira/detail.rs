use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension};

use crate::{
    adf,
    models::{AttachmentItem, IssueComment, IssueDetail, IssueStatus, IssueSummary, UserSummary},
    storage::{db::DEFAULT_SITE_ID, Storage},
};

use super::issues::{
    compare_updated_at, map_issue_summary_row, refresh_issue_fts, upsert_issue_row,
};

impl Storage {
    pub fn upsert_issue_detail(&self, detail: &IssueDetail) -> Result<()> {
        self.upsert_issue_detail_for_site(DEFAULT_SITE_ID, detail)
    }

    pub fn upsert_issue_detail_for_site(&self, site_id: &str, detail: &IssueDetail) -> Result<()> {
        let mut owned = detail.clone();
        self.upsert_issue_detail_for_site_merging(site_id, &mut owned, false)
    }

    /// Upserts a Jira issue detail for `site_id`, enforcing monotonic `updated_at` and optionally
    /// preserving previously cached `linked_pages` when `/remotelink` transiently failed.
    pub fn upsert_issue_detail_for_site_merging(
        &self,
        site_id: &str,
        detail: &mut IssueDetail,
        preserve_linked_pages: bool,
    ) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let existing_detail_raw: Option<String> = tx
                .query_row(
                    "SELECT detail_json FROM issues WHERE site_id = ?1 AND key = ?2",
                    params![site_id, &detail.summary.key],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();

            // A detail without a timestamp cannot be ordered against the cached row. It takes the
            // cached timestamp so the fetched detail is stored instead of dropped as older.
            if detail.summary.updated_at.trim().is_empty() {
                let existing_updated: Option<String> = tx
                    .query_row(
                        "SELECT updated_at FROM issues WHERE site_id = ?1 AND key = ?2",
                        params![site_id, &detail.summary.key],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(existing_updated) = existing_updated.filter(|s| !s.trim().is_empty()) {
                    detail.summary.updated_at = existing_updated;
                }
            }

            let applied = upsert_issue_row(
                &tx,
                site_id,
                &detail.summary,
                None,
                detail.summary.sprint_id,
            )?;
            if !applied {
                if let Some(raw) = existing_detail_raw.as_deref() {
                    if let Ok(newer) = serde_json::from_str::<IssueDetail>(raw) {
                        *detail = newer;
                    }
                }
                tx.commit()?;
                return Ok(());
            }

            if preserve_linked_pages {
                if let Some(raw) = existing_detail_raw.as_deref() {
                    if let Ok(prev) = serde_json::from_str::<IssueDetail>(raw) {
                        for lp in prev.linked_pages {
                            let exists = detail.linked_pages.iter().any(|cur| {
                                (!lp.page_id.is_empty() && cur.page_id == lp.page_id)
                                    || (!lp.web_url.is_empty() && cur.web_url == lp.web_url)
                            });
                            if !exists {
                                detail.linked_pages.push(lp);
                            }
                        }
                    }
                }
            }

            let issue = &detail.summary;
            let detail_json =
                serde_json::to_string(detail).context("Failed to serialize IssueDetail")?;
            tx.execute(
                "UPDATE issues SET description_markdown = ?1, detail_json = ?2, detail_updated_at = ?3 WHERE site_id = ?4 AND key = ?5",
                params![
                    detail.description_markdown,
                    detail_json,
                    issue.updated_at,
                    site_id,
                    issue.key
                ],
            )?;
            let plain_desc = if !detail.description_blocks.is_empty() {
                adf::blocks_to_plain_text(&detail.description_blocks)
            } else {
                detail.description_markdown.clone()
            };
            refresh_issue_fts(
                &tx,
                site_id,
                &issue.key,
                &issue.project_key,
                &issue.summary,
                &plain_desc,
                &issue.labels.join(" "),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_issue_detail(&self, key: &str) -> Result<Option<IssueDetail>> {
        self.get_issue_detail_for_site(DEFAULT_SITE_ID, key)
    }

    pub fn get_issue_detail_for_site(
        &self,
        site_id: &str,
        key: &str,
    ) -> Result<Option<IssueDetail>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                id, key, project_key, summary, status_json, priority_json,
                issue_type_json, assignee_json, reporter_json, parent_key,
                parent_summary, labels_json, story_points, sprint_id,
                sprint_name, comment_count, attachment_count, created_at,
                updated_at, web_url, detail_json
            FROM issues
            WHERE site_id = ?1 AND key = ?2
            ",
        )?;
        let row_opt: Option<(IssueSummary, Option<String>)> = stmt
            .query_row(params![site_id, key], |row| {
                let summary = map_issue_summary_row(row, 0)?;
                let detail_json: Option<String> = row.get(20)?;
                Ok((summary, detail_json))
            })
            .optional()?;
        match row_opt {
            Some((summary, Some(json_str))) if !json_str.trim().is_empty() => {
                let mut detail = serde_json::from_str::<IssueDetail>(&json_str)
                    .context("Failed to deserialize IssueDetail")?;
                // Reconcile summary fields from authoritative table columns so list and offline
                // reader views never split-brain after list/sync updates.
                detail.summary = summary;
                Ok(Some(detail))
            }
            _ => Ok(None),
        }
    }

    /// Returns `true` when cached `detail_json` was captured at an older `updated_at` than the
    /// latest list/sync summary row for `(site_id, key)`.
    pub fn is_issue_detail_stale_for_site(&self, site_id: &str, key: &str) -> Result<bool> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT updated_at, detail_updated_at, detail_json FROM issues WHERE site_id = ?1 AND key = ?2",
        )?;
        let row_opt: Option<(String, Option<String>, Option<String>)> = stmt
            .query_row(params![site_id, key], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;
        let Some((row_updated, detail_updated, detail_json)) = row_opt else {
            return Ok(false);
        };
        let Some(raw_json) = detail_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(false);
        };
        let effective_detail_updated = detail_updated
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                serde_json::from_str::<IssueDetail>(raw_json)
                    .ok()
                    .map(|d| d.summary.updated_at)
                    .filter(|s| !s.trim().is_empty())
            });
        let Some(du) = effective_detail_updated else {
            return Ok(false);
        };
        if row_updated.trim().is_empty() {
            return Ok(false);
        }
        Ok(compare_updated_at(&du, &row_updated) == std::cmp::Ordering::Less)
    }

    /// Returns the `updated_at` timestamp captured when `detail_json` was actually fetched
    /// (independent of any newer list/sync summary row reconciled on read).
    pub fn get_issue_detail_updated_at_for_site(
        &self,
        site_id: &str,
        key: &str,
    ) -> Result<Option<String>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT detail_updated_at, detail_json FROM issues WHERE site_id = ?1 AND key = ?2",
        )?;
        let row_opt: Option<(Option<String>, Option<String>)> = stmt
            .query_row(params![site_id, key], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((detail_updated, detail_json)) = row_opt else {
            return Ok(None);
        };
        let Some(raw_json) = detail_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        Ok(detail_updated
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                serde_json::from_str::<IssueDetail>(raw_json)
                    .ok()
                    .map(|d| d.summary.updated_at)
                    .filter(|s| !s.trim().is_empty())
            }))
    }

    /// Returns the latest summary row `updated_at` stored for `(site_id, key)`.
    pub fn get_issue_row_updated_at_for_site(
        &self,
        site_id: &str,
        key: &str,
    ) -> Result<Option<String>> {
        let conn = self.read_conn()?;
        let mut stmt =
            conn.prepare_cached("SELECT updated_at FROM issues WHERE site_id = ?1 AND key = ?2")?;
        let updated: Option<String> = stmt
            .query_row(params![site_id, key], |row| row.get(0))
            .optional()?;
        Ok(updated.filter(|s| !s.trim().is_empty()))
    }

    /// Updates cached `comments` inside `detail_json` and `comment_count` for `(site_id, key)`.
    pub fn update_issue_comments_for_site(
        &self,
        site_id: &str,
        key: &str,
        comments: &[IssueComment],
    ) -> Result<()> {
        self.update_issue_comments_for_site_with_total(site_id, key, comments, None)
    }

    /// Like `update_issue_comments_for_site`, with the comment total the server reported. The
    /// stored `comment_count` is the larger of `total` and `comments.len()`, so a capped or
    /// partial comment list does not lower the count.
    pub fn update_issue_comments_for_site_with_total(
        &self,
        site_id: &str,
        key: &str,
        comments: &[IssueComment],
        total: Option<usize>,
    ) -> Result<()> {
        let comment_count = total.unwrap_or(0).max(comments.len());
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        if let Some(raw) = tx
            .query_row(
                "SELECT detail_json FROM issues WHERE site_id = ?1 AND key = ?2",
                params![site_id, key],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
        {
            if let Ok(mut detail) = serde_json::from_str::<IssueDetail>(&raw) {
                detail.comments = comments.to_vec();
                detail.summary.comment_count = comment_count;
                let updated_json = serde_json::to_string(&detail)?;
                tx.execute(
                    "UPDATE issues SET detail_json = ?1, comment_count = ?2 WHERE site_id = ?3 AND key = ?4",
                    params![updated_json, comment_count as i64, site_id, key],
                )?;
            } else {
                tx.execute(
                    "UPDATE issues SET comment_count = ?1 WHERE site_id = ?2 AND key = ?3",
                    params![comment_count as i64, site_id, key],
                )?;
            }
        } else {
            tx.execute(
                "UPDATE issues SET comment_count = ?1 WHERE site_id = ?2 AND key = ?3",
                params![comment_count as i64, site_id, key],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Updates cached `attachments` inside `detail_json` and `attachment_count` for `(site_id, key)`.
    pub fn update_issue_attachments_for_site(
        &self,
        site_id: &str,
        key: &str,
        attachments: &[AttachmentItem],
    ) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        if let Some(raw) = tx
            .query_row(
                "SELECT detail_json FROM issues WHERE site_id = ?1 AND key = ?2",
                params![site_id, key],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
        {
            if let Ok(mut detail) = serde_json::from_str::<IssueDetail>(&raw) {
                detail.attachments = attachments.to_vec();
                detail.summary.attachment_count = attachments.len();
                let updated_json = serde_json::to_string(&detail)?;
                tx.execute(
                    "UPDATE issues SET detail_json = ?1, attachment_count = ?2 WHERE site_id = ?3 AND key = ?4",
                    params![updated_json, attachments.len() as i64, site_id, key],
                )?;
            } else {
                tx.execute(
                    "UPDATE issues SET attachment_count = ?1 WHERE site_id = ?2 AND key = ?3",
                    params![attachments.len() as i64, site_id, key],
                )?;
            }
        } else {
            tx.execute(
                "UPDATE issues SET attachment_count = ?1 WHERE site_id = ?2 AND key = ?3",
                params![attachments.len() as i64, site_id, key],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Immediately persists an issue status change (e.g. after a successful transition) to both
    /// `status_json` and cached `detail_json` so offline/reloaded views never regress.
    pub fn update_issue_status_for_site(
        &self,
        site_id: &str,
        key: &str,
        status: &IssueStatus,
    ) -> Result<()> {
        let status_json = serde_json::to_string(status)?;
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        if let Some(raw) = tx
            .query_row(
                "SELECT detail_json FROM issues WHERE site_id = ?1 AND key = ?2",
                params![site_id, key],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
        {
            if let Ok(mut detail) = serde_json::from_str::<IssueDetail>(&raw) {
                detail.summary.status = status.clone();
                let updated_json = serde_json::to_string(&detail)?;
                tx.execute(
                    "UPDATE issues SET status_json = ?1, detail_json = ?2 WHERE site_id = ?3 AND key = ?4",
                    params![status_json, updated_json, site_id, key],
                )?;
            } else {
                tx.execute(
                    "UPDATE issues SET status_json = ?1 WHERE site_id = ?2 AND key = ?3",
                    params![status_json, site_id, key],
                )?;
            }
        } else {
            tx.execute(
                "UPDATE issues SET status_json = ?1 WHERE site_id = ?2 AND key = ?3",
                params![status_json, site_id, key],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Immediately persists an issue assignee change to both `assignee_json` and cached `detail_json`.
    pub fn update_issue_assignee_for_site(
        &self,
        site_id: &str,
        key: &str,
        assignee: Option<&UserSummary>,
    ) -> Result<()> {
        let assignee_json = assignee.map(serde_json::to_string).transpose()?;
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        if let Some(raw) = tx
            .query_row(
                "SELECT detail_json FROM issues WHERE site_id = ?1 AND key = ?2",
                params![site_id, key],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
        {
            if let Ok(mut detail) = serde_json::from_str::<IssueDetail>(&raw) {
                detail.summary.assignee = assignee.cloned();
                let updated_json = serde_json::to_string(&detail)?;
                tx.execute(
                    "UPDATE issues SET assignee_json = ?1, detail_json = ?2 WHERE site_id = ?3 AND key = ?4",
                    params![assignee_json, updated_json, site_id, key],
                )?;
            } else {
                tx.execute(
                    "UPDATE issues SET assignee_json = ?1 WHERE site_id = ?2 AND key = ?3",
                    params![assignee_json, site_id, key],
                )?;
            }
        } else {
            tx.execute(
                "UPDATE issues SET assignee_json = ?1 WHERE site_id = ?2 AND key = ?3",
                params![assignee_json, site_id, key],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Appends a newly created Jira comment into cached `detail_json` (if present) and bumps
    /// `comment_count`, returning the resulting `comment_count`.
    pub fn append_issue_comment_for_site(
        &self,
        site_id: &str,
        key: &str,
        comment: &IssueComment,
    ) -> Result<usize> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let row_opt: Option<(i64, Option<String>)> = tx
            .query_row(
                "SELECT comment_count, detail_json FROM issues WHERE site_id = ?1 AND key = ?2",
                params![site_id, key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let mut new_count = 1usize;
        if let Some((prev_count, raw_opt)) = row_opt {
            let prev = prev_count.max(0) as usize;
            if let Some(raw) = raw_opt.as_deref().filter(|s| !s.trim().is_empty()) {
                if let Ok(mut detail) = serde_json::from_str::<IssueDetail>(raw) {
                    let already_exists = !comment.id.is_empty()
                        && detail.comments.iter().any(|c| c.id == comment.id);
                    if !already_exists {
                        detail.comments.push(comment.clone());
                        new_count = prev.saturating_add(1).max(detail.comments.len());
                    } else {
                        new_count = prev.max(detail.comments.len());
                    }
                    detail.summary.comment_count = new_count;
                    let updated_json = serde_json::to_string(&detail)?;
                    tx.execute(
                        "UPDATE issues SET detail_json = ?1, comment_count = ?2 WHERE site_id = ?3 AND key = ?4",
                        params![updated_json, new_count as i64, site_id, key],
                    )?;
                } else {
                    new_count = prev.saturating_add(1);
                    tx.execute(
                        "UPDATE issues SET comment_count = ?1 WHERE site_id = ?2 AND key = ?3",
                        params![new_count as i64, site_id, key],
                    )?;
                }
            } else {
                new_count = prev.saturating_add(1);
                tx.execute(
                    "UPDATE issues SET comment_count = ?1 WHERE site_id = ?2 AND key = ?3",
                    params![new_count as i64, site_id, key],
                )?;
            }
        }
        tx.commit()?;
        Ok(new_count)
    }

    /// Appends newly uploaded Jira attachments into cached `detail_json` (if present) and bumps
    /// `attachment_count`, returning the resulting `attachment_count`.
    pub fn append_issue_attachments_for_site(
        &self,
        site_id: &str,
        key: &str,
        new_atts: &[AttachmentItem],
    ) -> Result<usize> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let row_opt: Option<(i64, Option<String>)> = tx
            .query_row(
                "SELECT attachment_count, detail_json FROM issues WHERE site_id = ?1 AND key = ?2",
                params![site_id, key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let mut new_count = new_atts.len();
        if let Some((prev_count, raw_opt)) = row_opt {
            let prev = prev_count.max(0) as usize;
            if let Some(raw) = raw_opt.as_deref().filter(|s| !s.trim().is_empty()) {
                if let Ok(mut detail) = serde_json::from_str::<IssueDetail>(raw) {
                    let mut added = 0usize;
                    for att in new_atts {
                        let exists = !att.id.is_empty()
                            && detail
                                .attachments
                                .iter()
                                .any(|existing| existing.id == att.id);
                        if !exists {
                            detail.attachments.push(att.clone());
                            added += 1;
                        }
                    }
                    new_count = prev.saturating_add(added).max(detail.attachments.len());
                    detail.summary.attachment_count = new_count;
                    let updated_json = serde_json::to_string(&detail)?;
                    tx.execute(
                        "UPDATE issues SET detail_json = ?1, attachment_count = ?2 WHERE site_id = ?3 AND key = ?4",
                        params![updated_json, new_count as i64, site_id, key],
                    )?;
                } else {
                    new_count = prev.saturating_add(new_atts.len());
                    tx.execute(
                        "UPDATE issues SET attachment_count = ?1 WHERE site_id = ?2 AND key = ?3",
                        params![new_count as i64, site_id, key],
                    )?;
                }
            } else {
                new_count = prev.saturating_add(new_atts.len());
                tx.execute(
                    "UPDATE issues SET attachment_count = ?1 WHERE site_id = ?2 AND key = ?3",
                    params![new_count as i64, site_id, key],
                )?;
            }
        }
        tx.commit()?;
        Ok(new_count)
    }
}
