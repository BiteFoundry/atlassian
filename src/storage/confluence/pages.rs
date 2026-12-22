use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::{
    models::PageSummary,
    storage::{db::DEFAULT_SITE_ID, Storage},
};

impl Storage {
    pub fn upsert_pages(&self, pages: &[PageSummary]) -> Result<()> {
        self.upsert_pages_for_site(DEFAULT_SITE_ID, pages)
    }

    pub fn upsert_pages_for_site(&self, site_id: &str, pages: &[PageSummary]) -> Result<()> {
        self.upsert_pages_for_site_with_mode(
            site_id,
            pages,
            ParentUpdateMode::PreserveExistingOnNone,
        )
    }

    /// Upserts summaries whose `parent_id` is authoritative (e.g., space root listings or full
    /// revision probes), allowing `None` to clear an outdated `parent_id`.
    pub fn upsert_authoritative_pages_for_site(
        &self,
        site_id: &str,
        pages: &[PageSummary],
    ) -> Result<()> {
        self.upsert_pages_for_site_with_mode(site_id, pages, ParentUpdateMode::Authoritative)
    }

    fn upsert_pages_for_site_with_mode(
        &self,
        site_id: &str,
        pages: &[PageSummary],
        parent_mode: ParentUpdateMode,
    ) -> Result<()> {
        if pages.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            for page in pages {
                let outcome = upsert_page_row(&tx, site_id, page, parent_mode)?;
                if !outcome.applied && !outcome.fts_needs_refresh {
                    continue;
                }
                let (eff_space_key, eff_title, existing_body): (String, String, String) = tx
                    .query_row(
                        "SELECT space_key, title, body_markdown FROM pages WHERE site_id = ?1 AND id = ?2",
                        params![site_id, &page.id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .unwrap_or_else(|_| (page.space_key.clone(), page.title.clone(), String::new()));
                refresh_page_fts(
                    &tx,
                    site_id,
                    &page.id,
                    &eff_space_key,
                    &eff_title,
                    &existing_body,
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Looks up cached non-empty page titles for `(site_id, ids)`.
    pub fn get_page_titles_for_site(
        &self,
        site_id: &str,
        ids: &[String],
    ) -> Result<HashMap<String, String>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let conn = self.read_conn()?;
        let mut stmt =
            conn.prepare_cached("SELECT title FROM pages WHERE site_id = ?1 AND id = ?2")?;
        let mut titles = HashMap::new();
        for id in ids {
            if let Some(title) = stmt
                .query_row(params![site_id, id], |row| row.get::<_, String>(0))
                .optional()?
            {
                let trimmed = title.trim();
                if !trimmed.is_empty() {
                    titles.insert(id.clone(), trimmed.to_string());
                }
            }
        }
        Ok(titles)
    }

    /// Marks a page as confirmed childless after a complete, empty child listing.
    pub fn set_page_has_no_children_for_site(&self, site_id: &str, page_id: &str) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE pages SET has_children = 2 WHERE site_id = ?1 AND id = ?2",
            params![site_id, page_id],
        )?;
        Ok(())
    }

    /// Replaces `has_children` on freshly fetched summaries with what the cache knows.
    pub fn overlay_children_state_for_site(
        &self,
        site_id: &str,
        pages: &mut [PageSummary],
    ) -> Result<()> {
        if pages.is_empty() {
            return Ok(());
        }
        let conn = self.read_conn()?;
        let mut stmt =
            conn.prepare_cached("SELECT has_children FROM pages WHERE site_id = ?1 AND id = ?2")?;
        for page in pages {
            if let Some(raw) = stmt
                .query_row(params![site_id, &page.id], |row| row.get::<_, i32>(0))
                .optional()?
            {
                page.has_children = match raw {
                    1 => Some(true),
                    2 => Some(false),
                    _ => None,
                };
            }
        }
        Ok(())
    }

    pub fn list_pages_for_site(
        &self,
        site_id: &str,
        space_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<PageSummary>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.read_conn()?;
        if let Some(sk) = space_key {
            let mut stmt = conn.prepare_cached(
                "
                SELECT
                    id, space_id, space_key, parent_id, title, status,
                    version_number, author_name, updated_at, position, has_children, web_url, author_id
                FROM pages
                WHERE site_id = ?1 AND space_key = ?2
                ORDER BY updated_at DESC, title COLLATE NOCASE ASC, id ASC
                LIMIT ?3
                ",
            )?;
            let rows = stmt.query_map(params![site_id, sk, limit as i64], |row| {
                map_page_summary_row(row, 0)
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        } else {
            let mut stmt = conn.prepare_cached(
                "
                SELECT
                    id, space_id, space_key, parent_id, title, status,
                    version_number, author_name, updated_at, position, has_children, web_url, author_id
                FROM pages
                WHERE site_id = ?1
                ORDER BY updated_at DESC, title COLLATE NOCASE ASC, id ASC
                LIMIT ?2
                ",
            )?;
            let rows = stmt.query_map(params![site_id, limit as i64], |row| {
                map_page_summary_row(row, 0)
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        }
    }

    pub fn list_space_root_pages(&self, space_key: &str) -> Result<Vec<PageSummary>> {
        self.list_space_root_pages_for_site(DEFAULT_SITE_ID, space_key)
    }

    pub fn list_space_root_pages_for_site(
        &self,
        site_id: &str,
        space_key: &str,
    ) -> Result<Vec<PageSummary>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                id, space_id, space_key, parent_id, title, status,
                version_number, author_name, updated_at, position, has_children, web_url, author_id
            FROM pages
            WHERE site_id = ?1 AND space_key = ?2 AND (parent_id IS NULL OR parent_id = '')
            ORDER BY position ASC, title COLLATE NOCASE ASC, id ASC
            ",
        )?;
        let rows = stmt.query_map(params![site_id, space_key], |row| {
            map_page_summary_row(row, 0)
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn list_child_pages(&self, parent_id: &str) -> Result<Vec<PageSummary>> {
        self.list_child_pages_for_site(DEFAULT_SITE_ID, parent_id)
    }

    pub fn list_child_pages_for_site(
        &self,
        site_id: &str,
        parent_id: &str,
    ) -> Result<Vec<PageSummary>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                id, space_id, space_key, parent_id, title, status,
                version_number, author_name, updated_at, position, has_children, web_url, author_id
            FROM pages
            WHERE site_id = ?1 AND parent_id = ?2
            ORDER BY position ASC, title COLLATE NOCASE ASC, id ASC
            ",
        )?;
        let rows = stmt.query_map(params![site_id, parent_id], |row| {
            map_page_summary_row(row, 0)
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn list_recent_pages_for_site(
        &self,
        site_id: &str,
        limit: usize,
    ) -> Result<Vec<PageSummary>> {
        self.list_pages_for_site(site_id, None, limit)
    }

    pub fn list_recent_pages_all_sites(&self, limit: usize) -> Result<Vec<(String, PageSummary)>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                p.site_id,
                p.id, p.space_id, p.space_key, p.parent_id, p.title, p.status,
                p.version_number, p.author_name, p.updated_at, p.position, p.has_children, p.web_url, p.author_id
            FROM pages p
            WHERE NOT EXISTS (
                SELECT 1 FROM sites s WHERE s.site_id = p.site_id AND s.enabled = 0
            )
            ORDER BY p.updated_at DESC, p.site_id ASC, p.title COLLATE NOCASE ASC
            LIMIT ?1
            ",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            let site_id: String = row.get(0)?;
            let page = map_page_summary_row(row, 1)?;
            Ok((site_id, page))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn delete_page(&self, page_id: &str) -> Result<()> {
        self.delete_page_for_site(DEFAULT_SITE_ID, page_id)
    }

    pub fn delete_page_for_site(&self, site_id: &str, page_id: &str) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        tx.prepare_cached(
            "DELETE FROM pages_fts WHERE rowid = (SELECT rowid FROM pages WHERE site_id = ?1 AND id = ?2)",
        )?
        .execute(params![site_id, page_id])?;
        tx.prepare_cached("DELETE FROM pages WHERE site_id = ?1 AND id = ?2")?
            .execute(params![site_id, page_id])?;
        tx.commit()?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ParentUpdateMode {
    PreserveExistingOnNone,
    Authoritative,
}

pub(super) struct UpsertPageRowOutcome {
    pub(super) applied: bool,
    pub(super) fts_needs_refresh: bool,
}

fn resolve_page_space_key(
    conn: &Connection,
    site_id: &str,
    page_space_key: &str,
    incoming_space_id: &str,
    incoming_parent: Option<&str>,
    existing_space_key: Option<&str>,
) -> Result<String> {
    let mut resolved = page_space_key.trim().to_string();
    if resolved.is_empty() {
        if let Some(ex_sk) = existing_space_key {
            if !ex_sk.trim().is_empty() {
                resolved = ex_sk.to_string();
            }
        }
    }
    if resolved.is_empty() && !incoming_space_id.is_empty() {
        if let Some(sk) = conn
            .query_row(
                "SELECT key FROM spaces WHERE site_id = ?1 AND id = ?2",
                params![site_id, incoming_space_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            if !sk.trim().is_empty() {
                resolved = sk;
            }
        }
    }
    if resolved.is_empty() {
        if let Some(pid) = incoming_parent {
            if let Some(sk) = conn
                .query_row(
                    "SELECT space_key FROM pages WHERE site_id = ?1 AND id = ?2",
                    params![site_id, pid],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
            {
                if !sk.trim().is_empty() {
                    resolved = sk;
                }
            }
        }
    }
    Ok(resolved)
}

pub(super) fn upsert_page_row(
    conn: &Connection,
    site_id: &str,
    page: &PageSummary,
    parent_mode: ParentUpdateMode,
) -> Result<UpsertPageRowOutcome> {
    let incoming_parent = page
        .parent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let incoming_space_id = page.space_id.trim();

    let existing: Option<(i32, String, Option<String>, String, String, String)> = conn
        .query_row(
            "SELECT version_number, updated_at, parent_id, space_id, space_key, web_url FROM pages WHERE site_id = ?1 AND id = ?2",
            params![site_id, &page.id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?;

    let resolved_space_key = resolve_page_space_key(
        conn,
        site_id,
        &page.space_key,
        incoming_space_id,
        incoming_parent,
        existing.as_ref().map(|e| e.4.as_str()),
    )?;

    if let Some((
        existing_ver,
        existing_updated,
        existing_parent,
        existing_space_id,
        existing_space_key,
        existing_web_url,
    )) = existing
    {
        let existing_parent_nonempty = existing_parent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let version_missing = page.version_number <= 0 && existing_ver > 0;
        let version_older = page.version_number > 0 && page.version_number < existing_ver;
        let same_version_older_time = page.version_number == existing_ver
            && !existing_updated.trim().is_empty()
            && !page.updated_at.trim().is_empty()
            && crate::storage::jira::compare_updated_at(&page.updated_at, &existing_updated)
                == std::cmp::Ordering::Less;

        if version_missing || version_older || same_version_older_time {
            // Keep content/version monotonic, while enriching hierarchy and space metadata separately.
            let next_parent: Option<&str> = match parent_mode {
                ParentUpdateMode::Authoritative if version_missing => incoming_parent,
                _ if version_missing && incoming_parent.is_some() => incoming_parent,
                _ if existing_parent_nonempty.is_none() => incoming_parent,
                _ => existing_parent_nonempty,
            };
            let next_space_id =
                if existing_space_id.trim().is_empty() && !incoming_space_id.is_empty() {
                    incoming_space_id
                } else {
                    existing_space_id.as_str()
                };
            let next_space_key =
                if existing_space_key.trim().is_empty() && !resolved_space_key.is_empty() {
                    resolved_space_key.as_str()
                } else {
                    existing_space_key.as_str()
                };
            let next_web_url =
                if existing_web_url.trim().is_empty() && !page.web_url.trim().is_empty() {
                    page.web_url.trim()
                } else {
                    existing_web_url.as_str()
                };

            let space_key_changed = next_space_key != existing_space_key;
            let hierarchy_changed = next_parent != existing_parent_nonempty
                || next_space_id != existing_space_id
                || space_key_changed
                || next_web_url != existing_web_url;
            if hierarchy_changed {
                conn.execute(
                    "UPDATE pages SET parent_id = ?1, space_id = ?2, space_key = ?3, web_url = ?4 WHERE site_id = ?5 AND id = ?6",
                    params![
                        next_parent,
                        next_space_id,
                        next_space_key,
                        next_web_url,
                        site_id,
                        &page.id,
                    ],
                )?;
            }
            if let Some(pid) = next_parent {
                conn.execute(
                    "UPDATE pages SET has_children = 1 WHERE site_id = ?1 AND id = ?2",
                    params![site_id, pid],
                )?;
            }
            return Ok(UpsertPageRowOutcome {
                applied: false,
                fts_needs_refresh: space_key_changed,
            });
        }
    }

    let authoritative_flag = if parent_mode == ParentUpdateMode::Authoritative {
        1i32
    } else {
        0i32
    };

    conn.prepare_cached(
        "
        INSERT INTO pages (
            site_id, id, space_id, space_key, parent_id, title, status,
            version_number, author_name, updated_at, position, has_children, web_url, author_id
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7,
            ?8, ?9, ?10, ?11, ?12, ?13, ?14
        )
        ON CONFLICT(site_id, id) DO UPDATE SET
            space_id = CASE WHEN excluded.space_id != '' THEN excluded.space_id ELSE pages.space_id END,
            space_key = CASE WHEN excluded.space_key != '' THEN excluded.space_key ELSE pages.space_key END,
            parent_id = CASE
                WHEN ?15 != 0 THEN excluded.parent_id
                WHEN excluded.parent_id IS NOT NULL AND excluded.parent_id != '' THEN excluded.parent_id
                ELSE pages.parent_id
            END,
            title = CASE WHEN excluded.title != '' THEN excluded.title ELSE pages.title END,
            status = CASE WHEN excluded.status != '' THEN excluded.status ELSE pages.status END,
            version_number = CASE WHEN excluded.version_number > 0 THEN excluded.version_number ELSE pages.version_number END,
            author_id = CASE WHEN excluded.author_name IS NOT NULL OR excluded.author_id IS NOT NULL
                THEN excluded.author_id ELSE pages.author_id END,
            author_name = CASE WHEN excluded.author_id IS NOT NULL THEN excluded.author_name
                ELSE COALESCE(excluded.author_name, pages.author_name) END,
            updated_at = CASE WHEN excluded.updated_at != '' THEN excluded.updated_at ELSE pages.updated_at END,
            position = CASE WHEN ?15 != 0 OR excluded.position != 0 THEN excluded.position ELSE pages.position END,
            has_children = CASE WHEN excluded.has_children != 0 THEN excluded.has_children ELSE pages.has_children END,
            web_url = CASE WHEN excluded.web_url != '' THEN excluded.web_url ELSE pages.web_url END
        ",
    )?
    .execute(params![
        site_id,
        page.id,
        incoming_space_id,
        resolved_space_key,
        incoming_parent,
        page.title,
        page.status,
        page.version_number,
        page.author_name,
        page.updated_at,
        page.position,
        match page.has_children {
            Some(true) => 1i32,
            Some(false) => 2i32,
            None => 0i32,
        },
        page.web_url,
        page.author_id,
        authoritative_flag,
    ])?;
    if let Some(pid) = incoming_parent {
        conn.prepare_cached("UPDATE pages SET has_children = 1 WHERE site_id = ?1 AND id = ?2")?
            .execute(params![site_id, pid])?;
    }
    Ok(UpsertPageRowOutcome {
        applied: true,
        fts_needs_refresh: true,
    })
}

pub(super) fn refresh_page_fts(
    conn: &Connection,
    site_id: &str,
    page_id: &str,
    space_key: &str,
    title: &str,
    body_text: &str,
) -> Result<()> {
    let Some(rowid): Option<i64> = conn
        .prepare_cached("SELECT rowid FROM pages WHERE site_id = ?1 AND id = ?2")?
        .query_row(params![site_id, page_id], |r| r.get(0))
        .optional()?
    else {
        return Ok(());
    };
    if let Some((cur_space, cur_title, cur_body)) = conn
        .prepare_cached("SELECT space_key, title, body_text FROM pages_fts WHERE rowid = ?1")?
        .query_row([rowid], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .optional()?
    {
        if cur_space == space_key && cur_title == title && cur_body == body_text {
            return Ok(());
        }
        conn.prepare_cached("DELETE FROM pages_fts WHERE rowid = ?1")?
            .execute([rowid])?;
    }
    conn.prepare_cached(
        "
        INSERT INTO pages_fts (rowid, site_id, page_id, space_key, title, body_text)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        ",
    )?
    .execute(params![
        rowid, site_id, page_id, space_key, title, body_text
    ])?;
    Ok(())
}

pub(super) fn map_page_summary_row(row: &Row<'_>, offset: usize) -> rusqlite::Result<PageSummary> {
    Ok(PageSummary {
        id: row.get(offset)?,
        space_id: row.get(offset + 1)?,
        space_key: row.get(offset + 2)?,
        parent_id: row.get(offset + 3)?,
        title: row.get(offset + 4)?,
        status: row.get(offset + 5)?,
        version_number: row.get(offset + 6)?,
        author_id: row.get(offset + 12)?,
        author_name: row.get(offset + 7)?,
        updated_at: row.get(offset + 8)?,
        position: row.get(offset + 9)?,
        has_children: match row.get::<_, i32>(offset + 10)? {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        },
        web_url: row.get(offset + 11)?,
    })
}
