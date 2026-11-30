use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::{
    models::{ListPage, PageSummary},
    storage::Storage,
};

impl Storage {
    /// Removes cached root pages in `(site_id, space_key)` that are absent from a complete
    /// root-page listing snapshot, together with every page cached below them, and returns the
    /// number of page rows removed. The space key is matched case-insensitively. Pages in
    /// `keep_ids` are never removed. Never touches other spaces/sites.
    pub fn prune_space_root_pages_for_site(
        &self,
        site_id: &str,
        space_key: &str,
        keep_ids: &[String],
    ) -> Result<usize> {
        let keep: HashSet<&str> = keep_ids.iter().map(String::as_str).collect();
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let existing_ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM pages WHERE site_id = ?1 AND space_key = ?2 COLLATE NOCASE AND (parent_id IS NULL OR parent_id = '')",
            )?;
            let rows = stmt.query_map(params![site_id, space_key], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let doomed: Vec<String> = existing_ids
            .into_iter()
            .filter(|pid| !keep.contains(pid.as_str()))
            .collect();
        let removed = delete_pages_with_descendants(&tx, site_id, doomed, &keep)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Removes cached child pages under `(site_id, parent_id)` absent from a complete child
    /// listing, together with every page cached below them, and returns the number of page rows
    /// removed. Pages in `keep_ids` and `parent_id` itself are never removed.
    pub fn prune_child_pages_for_site(
        &self,
        site_id: &str,
        parent_id: &str,
        keep_ids: &[String],
    ) -> Result<usize> {
        let mut keep: HashSet<&str> = keep_ids.iter().map(String::as_str).collect();
        keep.insert(parent_id);
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let existing_ids: Vec<String> = {
            let mut stmt =
                tx.prepare("SELECT id FROM pages WHERE site_id = ?1 AND parent_id = ?2")?;
            let rows = stmt.query_map(params![site_id, parent_id], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let doomed: Vec<String> = existing_ids
            .into_iter()
            .filter(|pid| !keep.contains(pid.as_str()))
            .collect();
        let removed = delete_pages_with_descendants(&tx, site_id, doomed, &keep)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Stores one fetched page of space root pages. Prunes only on a complete first page.
    pub fn record_root_pages_page_for_site(
        &self,
        site_id: &str,
        space_key: &str,
        page: &ListPage<PageSummary>,
        first_page: bool,
    ) -> Result<()> {
        self.upsert_authoritative_pages_for_site(site_id, &page.items)?;
        if first_page && page.has_more == Some(false) {
            let keep: Vec<String> = page.items.iter().map(|p| p.id.clone()).collect();
            self.prune_space_root_pages_for_site(site_id, space_key, &keep)?;
        }
        Ok(())
    }

    /// Stores one fetched page of child pages. Prunes and records childless state only on a complete first page.
    pub fn record_child_pages_page_for_site(
        &self,
        site_id: &str,
        parent_id: &str,
        page: &ListPage<PageSummary>,
        first_page: bool,
    ) -> Result<()> {
        self.upsert_pages_for_site(site_id, &page.items)?;
        if first_page && page.has_more == Some(false) {
            let keep: Vec<String> = page.items.iter().map(|p| p.id.clone()).collect();
            self.prune_child_pages_for_site(site_id, parent_id, &keep)?;
            if page.items.is_empty() {
                self.set_page_has_no_children_for_site(site_id, parent_id)?;
            }
        }
        Ok(())
    }
}

/// Deletes `doomed` pages of `site_id` and every page cached below them (following `parent_id`)
/// from `pages` and `pages_fts`, so a removed page leaves no orphaned subtree behind. Pages in
/// `keep` are never deleted and nothing below them is visited. Returns the page rows deleted.
fn delete_pages_with_descendants(
    conn: &Connection,
    site_id: &str,
    doomed: Vec<String>,
    keep: &HashSet<&str>,
) -> Result<usize> {
    let mut seen: HashSet<String> = doomed.iter().cloned().collect();
    let mut queue = doomed;
    {
        let mut children =
            conn.prepare("SELECT id FROM pages WHERE site_id = ?1 AND parent_id = ?2")?;
        let mut next = 0;
        while next < queue.len() {
            let pid = queue[next].clone();
            next += 1;
            if pid.is_empty() {
                // An empty `parent_id` marks a root page, not a child of a page with an empty id.
                continue;
            }
            let rows = children.query_map(params![site_id, &pid], |r| r.get::<_, String>(0))?;
            for child in rows.collect::<rusqlite::Result<Vec<_>>>()? {
                if !keep.contains(child.as_str()) && seen.insert(child.clone()) {
                    queue.push(child);
                }
            }
        }
    }

    let mut removed = 0usize;
    let mut del_fts = conn.prepare_cached(
        "DELETE FROM pages_fts WHERE rowid = (SELECT rowid FROM pages WHERE site_id = ?1 AND id = ?2)",
    )?;
    let mut del_page = conn.prepare_cached("DELETE FROM pages WHERE site_id = ?1 AND id = ?2")?;
    for pid in &queue {
        del_fts.execute(params![site_id, pid])?;
        removed += del_page.execute(params![site_id, pid])?;
    }
    Ok(removed)
}
