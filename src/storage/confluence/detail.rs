use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension};

use crate::{
    adf,
    models::{AttachmentItem, ConfluenceComment, PageDetail, PageSummary},
    storage::{db::DEFAULT_SITE_ID, Storage},
};

use super::pages::{map_page_summary_row, refresh_page_fts, upsert_page_row, ParentUpdateMode};

impl Storage {
    pub fn upsert_page_detail(&self, detail: &PageDetail) -> Result<()> {
        self.upsert_page_detail_for_site(DEFAULT_SITE_ID, detail)
    }

    pub fn upsert_page_detail_for_site(&self, site_id: &str, detail: &PageDetail) -> Result<()> {
        let mut owned = detail.clone();
        self.upsert_page_detail_for_site_merging(site_id, &mut owned, false, false, false)
    }

    /// Upserts a Confluence page detail for `site_id`, enforcing monotonic `version_number` and
    /// optionally preserving previously cached labels, attachments, or comments when those
    /// subresource calls fail transiently.
    pub fn upsert_page_detail_for_site_merging(
        &self,
        site_id: &str,
        detail: &mut PageDetail,
        preserve_labels: bool,
        preserve_attachments: bool,
        preserve_comments: bool,
    ) -> Result<()> {
        self.upsert_page_detail_for_site_merging_inner(
            site_id,
            detail,
            preserve_labels,
            preserve_attachments,
            preserve_comments,
            false,
        )
    }

    /// Upserts a Confluence page detail using [`PageSubresourceStatus`] flags to preserve
    /// previously cached labels, attachments, comments, or ancestors when any subresource failed.
    pub fn upsert_page_detail_for_site_with_meta(
        &self,
        site_id: &str,
        detail: &mut PageDetail,
        meta: crate::atlassian::confluence::PageSubresourceStatus,
    ) -> Result<()> {
        self.upsert_page_detail_for_site_merging_inner(
            site_id,
            detail,
            !meta.labels_ok,
            !meta.attachments_ok,
            !meta.comments_ok,
            !meta.ancestors_ok,
        )
    }

    fn upsert_page_detail_for_site_merging_inner(
        &self,
        site_id: &str,
        detail: &mut PageDetail,
        preserve_labels: bool,
        preserve_attachments: bool,
        preserve_comments: bool,
        preserve_ancestors: bool,
    ) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let existing_detail_raw: Option<String> = tx
                .query_row(
                    "SELECT detail_json FROM pages WHERE site_id = ?1 AND id = ?2",
                    params![site_id, &detail.summary.id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();

            let outcome = upsert_page_row(
                &tx,
                site_id,
                &detail.summary,
                ParentUpdateMode::Authoritative,
            )?;
            if !outcome.applied {
                if let Some(raw) = existing_detail_raw.as_deref() {
                    if let Ok(mut newer) = serde_json::from_str::<PageDetail>(raw) {
                        if let Ok(reconciled_summary) = tx.query_row(
                            "
                            SELECT
                                id, space_id, space_key, parent_id, title, status,
                                version_number, author_name, updated_at, position, has_children, web_url, author_id
                            FROM pages
                            WHERE site_id = ?1 AND id = ?2
                            ",
                            params![site_id, &detail.summary.id],
                            |row| map_page_summary_row(row, 0),
                        ) {
                            newer.summary = reconciled_summary;
                        }
                        *detail = newer;
                    }
                }
                if outcome.fts_needs_refresh {
                    if let Ok((eff_space_key, eff_title, existing_body)) = tx.query_row(
                        "SELECT space_key, title, body_markdown FROM pages WHERE site_id = ?1 AND id = ?2",
                        params![site_id, &detail.summary.id],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
                    ) {
                        refresh_page_fts(
                            &tx,
                            site_id,
                            &detail.summary.id,
                            &eff_space_key,
                            &eff_title,
                            &existing_body,
                        )?;
                    }
                }
                tx.commit()?;
                return Ok(());
            }

            if let Ok(reconciled_summary) = tx.query_row(
                "
                SELECT
                    id, space_id, space_key, parent_id, title, status,
                    version_number, author_name, updated_at, position, has_children, web_url, author_id
                FROM pages
                WHERE site_id = ?1 AND id = ?2
                ",
                params![site_id, &detail.summary.id],
                |row| map_page_summary_row(row, 0),
            ) {
                detail.summary = reconciled_summary;
            }

            if preserve_labels || preserve_attachments || preserve_comments || preserve_ancestors {
                if let Some(raw) = existing_detail_raw.as_deref() {
                    if let Ok(prev) = serde_json::from_str::<PageDetail>(raw) {
                        if preserve_labels && detail.labels.is_empty() {
                            detail.labels = prev.labels;
                        }
                        if preserve_attachments && detail.attachments.is_empty() {
                            detail.attachments = prev.attachments;
                        }
                        if preserve_comments && detail.comments.is_empty() {
                            detail.comments = prev.comments;
                        }
                        if preserve_ancestors && detail.ancestors.is_empty() {
                            detail.ancestors = prev.ancestors;
                        }
                    }
                }
            }

            let page = &detail.summary;
            let detail_json =
                serde_json::to_string(detail).context("Failed to serialize PageDetail")?;
            tx.execute(
                "UPDATE pages SET body_markdown = ?1, detail_json = ?2, detail_version = ?3 WHERE site_id = ?4 AND id = ?5",
                params![
                    detail.body_markdown,
                    detail_json,
                    page.version_number,
                    site_id,
                    page.id
                ],
            )?;
            let plain_body = if !detail.blocks.is_empty() {
                adf::blocks_to_plain_text(&detail.blocks)
            } else {
                detail.body_markdown.clone()
            };
            refresh_page_fts(
                &tx,
                site_id,
                &page.id,
                &page.space_key,
                &page.title,
                &plain_body,
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_page_detail(&self, page_id: &str) -> Result<Option<PageDetail>> {
        self.get_page_detail_for_site(DEFAULT_SITE_ID, page_id)
    }

    pub fn get_page_detail_for_site(
        &self,
        site_id: &str,
        page_id: &str,
    ) -> Result<Option<PageDetail>> {
        let me = self.identity_for_site(site_id).ok().flatten();
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                id, space_id, space_key, parent_id, title, status,
                version_number, author_name, updated_at, position, has_children, web_url, author_id,
                detail_json
            FROM pages
            WHERE site_id = ?1 AND id = ?2
            ",
        )?;
        let row_opt: Option<(PageSummary, Option<String>)> = stmt
            .query_row(params![site_id, page_id], |row| {
                let summary = map_page_summary_row(row, 0)?;
                let detail_json: Option<String> = row.get(13)?;
                Ok((summary, detail_json))
            })
            .optional()?;
        match row_opt {
            Some((summary, Some(json_str))) if !json_str.trim().is_empty() => {
                let mut detail = serde_json::from_str::<PageDetail>(&json_str)
                    .context("Failed to deserialize PageDetail")?;
                // Reconcile summary metadata with authoritative table columns so list and
                // offline reader views never split-brain after list/sync updates.
                detail.summary = summary;
                if let Some(me) = me {
                    detail.resolve_authors(&me);
                }
                Ok(Some(detail))
            }
            _ => Ok(None),
        }
    }

    /// Returns `true` when cached `detail_json` was captured at an older `version_number` than
    /// the latest list/sync summary row for `(site_id, page_id)`.
    pub fn is_page_detail_stale_for_site(&self, site_id: &str, page_id: &str) -> Result<bool> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT version_number, detail_version, detail_json FROM pages WHERE site_id = ?1 AND id = ?2",
        )?;
        let row_opt: Option<(i32, Option<i32>, Option<String>)> = stmt
            .query_row(params![site_id, page_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;
        let Some((row_ver, detail_ver, detail_json)) = row_opt else {
            return Ok(false);
        };
        let Some(raw_json) = detail_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(false);
        };
        let effective_detail_ver = detail_ver.or_else(|| {
            serde_json::from_str::<PageDetail>(raw_json)
                .ok()
                .map(|d| d.summary.version_number)
        });
        Ok(effective_detail_ver.is_some_and(|dv| dv < row_ver))
    }

    /// Returns the `version_number` captured when `detail_json` was actually fetched
    /// (independent of any newer list/sync summary row reconciled on read).
    pub fn get_page_detail_version_for_site(
        &self,
        site_id: &str,
        page_id: &str,
    ) -> Result<Option<i32>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT detail_version, detail_json FROM pages WHERE site_id = ?1 AND id = ?2",
        )?;
        let row_opt: Option<(Option<i32>, Option<String>)> = stmt
            .query_row(params![site_id, page_id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        let Some((detail_ver, detail_json)) = row_opt else {
            return Ok(None);
        };
        let Some(raw_json) = detail_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        Ok(detail_ver.or_else(|| {
            serde_json::from_str::<PageDetail>(raw_json)
                .ok()
                .map(|d| d.summary.version_number)
        }))
    }

    /// Returns the latest summary row `version_number` stored for `(site_id, page_id)`.
    pub fn get_page_row_version_for_site(
        &self,
        site_id: &str,
        page_id: &str,
    ) -> Result<Option<i32>> {
        let conn = self.read_conn()?;
        let mut stmt =
            conn.prepare_cached("SELECT version_number FROM pages WHERE site_id = ?1 AND id = ?2")?;
        let ver: Option<i32> = stmt
            .query_row(params![site_id, page_id], |row| row.get(0))
            .optional()?;
        Ok(ver)
    }

    /// Updates cached `comments` inside `detail_json` for `(site_id, page_id)`.
    pub fn update_page_comments_for_site(
        &self,
        site_id: &str,
        page_id: &str,
        comments: &[ConfluenceComment],
    ) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        if let Some(raw) = tx
            .query_row(
                "SELECT detail_json FROM pages WHERE site_id = ?1 AND id = ?2",
                params![site_id, page_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
        {
            if let Ok(mut detail) = serde_json::from_str::<PageDetail>(&raw) {
                detail.comments = comments.to_vec();
                let updated_json = serde_json::to_string(&detail)?;
                tx.execute(
                    "UPDATE pages SET detail_json = ?1 WHERE site_id = ?2 AND id = ?3",
                    params![updated_json, site_id, page_id],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Updates cached `attachments` inside `detail_json` for `(site_id, page_id)`.
    pub fn update_page_attachments_for_site(
        &self,
        site_id: &str,
        page_id: &str,
        attachments: &[AttachmentItem],
    ) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        if let Some(raw) = tx
            .query_row(
                "SELECT detail_json FROM pages WHERE site_id = ?1 AND id = ?2",
                params![site_id, page_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
        {
            if let Ok(mut detail) = serde_json::from_str::<PageDetail>(&raw) {
                detail.attachments = attachments.to_vec();
                let updated_json = serde_json::to_string(&detail)?;
                tx.execute(
                    "UPDATE pages SET detail_json = ?1 WHERE site_id = ?2 AND id = ?3",
                    params![updated_json, site_id, page_id],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Appends a newly posted Confluence comment into cached `detail_json` (if present).
    pub fn append_page_comment_for_site(
        &self,
        site_id: &str,
        page_id: &str,
        comment: &ConfluenceComment,
    ) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        if let Some(raw) = tx
            .query_row(
                "SELECT detail_json FROM pages WHERE site_id = ?1 AND id = ?2",
                params![site_id, page_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
        {
            if let Ok(mut detail) = serde_json::from_str::<PageDetail>(&raw) {
                let exists = !comment.id.is_empty()
                    && detail
                        .comments
                        .iter()
                        .any(|existing| existing.id == comment.id);
                if !exists {
                    detail.comments.push(comment.clone());
                    let updated_json = serde_json::to_string(&detail)?;
                    tx.execute(
                        "UPDATE pages SET detail_json = ?1 WHERE site_id = ?2 AND id = ?3",
                        params![updated_json, site_id, page_id],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Appends newly uploaded Confluence attachments into cached `detail_json` (if present).
    pub fn append_page_attachments_for_site(
        &self,
        site_id: &str,
        page_id: &str,
        new_atts: &[AttachmentItem],
    ) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        if let Some(raw) = tx
            .query_row(
                "SELECT detail_json FROM pages WHERE site_id = ?1 AND id = ?2",
                params![site_id, page_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
        {
            if let Ok(mut detail) = serde_json::from_str::<PageDetail>(&raw) {
                let mut changed = false;
                for att in new_atts {
                    let exists = !att.id.is_empty()
                        && detail
                            .attachments
                            .iter()
                            .any(|existing| existing.id == att.id);
                    if !exists {
                        detail.attachments.push(att.clone());
                        changed = true;
                    }
                }
                if changed {
                    let updated_json = serde_json::to_string(&detail)?;
                    tx.execute(
                        "UPDATE pages SET detail_json = ?1 WHERE site_id = ?2 AND id = ?3",
                        params![updated_json, site_id, page_id],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
}
