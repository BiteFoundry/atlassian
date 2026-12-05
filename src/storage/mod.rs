//! Unified SQLite WAL + FTS5 local cache (`cache.db`) for multi-site Jira projects, boards, sprints, issues, and Confluence spaces & pages.

pub mod confluence;
pub mod db;
pub mod jira;
mod schema;
mod search;

#[cfg(test)]
mod tests;

use std::{collections::HashMap, path::Path};

use anyhow::{anyhow, Result};
use bitefoundry_sqlite::{ReadConnGuard, SqlitePool};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::models::UserSummary;

pub use db::{DEFAULT_SITE_ID, SCHEMA_VERSION};
pub use jira::IssueListFilter;
pub(crate) use search::sort_federated_hits;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheCounts {
    pub projects: usize,
    pub boards: usize,
    pub issues: usize,
    pub spaces: usize,
    pub pages: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteRecord {
    pub site_id: String,
    pub name: String,
    pub site_url: String,
    pub deployment: String,
    pub enabled: bool,
    pub last_synced_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteScoped<T> {
    pub site_id: String,
    pub item: T,
}

impl<T> SiteScoped<T> {
    pub fn new(site_id: impl Into<String>, item: T) -> Self {
        Self {
            site_id: site_id.into(),
            item,
        }
    }
}

impl<T> From<(String, T)> for SiteScoped<T> {
    fn from((site_id, item): (String, T)) -> Self {
        Self { site_id, item }
    }
}

#[derive(Clone)]
pub struct Storage {
    pub(crate) pool: SqlitePool,
}

impl Storage {
    pub fn open(path: &Path) -> Result<Self> {
        db::open_file(path)
    }

    pub fn open_readonly(path: &Path) -> Result<Self> {
        Ok(Self {
            pool: SqlitePool::open_readonly(path)?,
        })
    }

    pub fn open_in_memory() -> Result<Self> {
        db::open_memory()
    }

    /// Releases SQLite page-cache memory (`PRAGMA optimize` + `shrink_memory`).
    pub fn shrink_memory(&self) -> Result<()> {
        self.pool.shrink_memory()
    }

    pub fn path(&self) -> Option<&Path> {
        (!self.pool.is_in_memory()).then(|| self.pool.path())
    }

    pub(crate) fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.pool
            .writer()
            .lock()
            .map_err(|_| anyhow!("SQLite connection mutex poisoned"))
    }

    pub(crate) fn read_conn(&self) -> Result<ReadConnGuard<'_>> {
        self.pool.read_conn()
    }

    pub fn upsert_site(&self, site: &SiteRecord) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "
            INSERT INTO sites (site_id, name, site_url, deployment, enabled, last_synced_at, last_error)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(site_id) DO UPDATE SET
                name = excluded.name,
                site_url = excluded.site_url,
                deployment = excluded.deployment,
                enabled = excluded.enabled,
                last_synced_at = COALESCE(excluded.last_synced_at, sites.last_synced_at),
                last_error = CASE
                    WHEN excluded.last_synced_at IS NOT NULL OR excluded.last_error IS NOT NULL
                        THEN excluded.last_error
                    ELSE sites.last_error
                END
            ",
            params![
                site.site_id,
                site.name,
                site.site_url,
                site.deployment,
                if site.enabled { 1i32 } else { 0i32 },
                site.last_synced_at,
                site.last_error,
            ],
        )?;
        Ok(())
    }

    pub fn list_sites(&self) -> Result<Vec<SiteRecord>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT site_id, name, site_url, deployment, enabled, last_synced_at, last_error
            FROM sites
            ORDER BY enabled DESC, name COLLATE NOCASE ASC, site_id ASC
            ",
        )?;
        let rows = stmt.query_map([], map_site_record_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_site(&self, site_id: &str) -> Result<Option<SiteRecord>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT site_id, name, site_url, deployment, enabled, last_synced_at, last_error
            FROM sites
            WHERE site_id = ?1
            ",
        )?;
        let record = stmt.query_row([site_id], map_site_record_row).optional()?;
        Ok(record)
    }

    pub fn record_site_sync(
        &self,
        site_id: &str,
        synced_at: &str,
        err: Option<&str>,
    ) -> Result<()> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare_cached(
            "UPDATE sites SET last_synced_at = ?1, last_error = ?2 WHERE site_id = ?3",
        )?;
        stmt.execute(params![synced_at, err, site_id])?;
        Ok(())
    }

    pub fn delete_site_data(&self, site_id: &str) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM issues_fts WHERE rowid IN (SELECT rowid FROM issues WHERE site_id = ?1)",
            [site_id],
        )?;
        tx.execute(
            "DELETE FROM pages_fts WHERE rowid IN (SELECT rowid FROM pages WHERE site_id = ?1)",
            [site_id],
        )?;
        tx.execute("DELETE FROM issues WHERE site_id = ?1", [site_id])?;
        tx.execute("DELETE FROM board_sprints WHERE site_id = ?1", [site_id])?;
        tx.execute("DELETE FROM sprints WHERE site_id = ?1", [site_id])?;
        tx.execute("DELETE FROM boards WHERE site_id = ?1", [site_id])?;
        tx.execute("DELETE FROM projects WHERE site_id = ?1", [site_id])?;
        tx.execute("DELETE FROM saved_filters WHERE site_id = ?1", [site_id])?;
        tx.execute("DELETE FROM pages WHERE site_id = ?1", [site_id])?;
        tx.execute("DELETE FROM spaces WHERE site_id = ?1", [site_id])?;
        tx.execute("DELETE FROM site_identities WHERE site_id = ?1", [site_id])?;
        tx.execute("DELETE FROM sites WHERE site_id = ?1", [site_id])?;
        tx.commit()?;
        Ok(())
    }

    /// Remembers who is signed in to a site, for offline "assigned to me" filters.
    pub fn save_identity_for_site(&self, site_id: &str, user: &UserSummary) -> Result<()> {
        let user_json = serde_json::to_string(user)?;
        let conn = self.lock_conn()?;
        conn.execute(
            "
            INSERT INTO site_identities (site_id, user_json, updated_at)
            VALUES (?1, ?2, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
            ON CONFLICT(site_id) DO UPDATE SET
                user_json = excluded.user_json,
                updated_at = excluded.updated_at
            ",
            params![site_id, user_json],
        )?;
        Ok(())
    }

    /// The user [Self::save_identity_for_site] stored for a site, if any.
    pub fn identity_for_site(&self, site_id: &str) -> Result<Option<UserSummary>> {
        let conn = self.read_conn()?;
        let mut stmt =
            conn.prepare_cached("SELECT user_json FROM site_identities WHERE site_id = ?1")?;
        let user_json: Option<String> = stmt.query_row([site_id], |row| row.get(0)).optional()?;
        Ok(user_json.and_then(|raw| serde_json::from_str(&raw).ok()))
    }

    /// All cached per-site signed-in identities, keyed by `site_id`.
    pub fn list_identities(&self) -> Result<HashMap<String, UserSummary>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached("SELECT site_id, user_json FROM site_identities")?;
        let mut out = HashMap::new();
        let rows = stmt.query_map([], |row| {
            let sid: String = row.get(0)?;
            let raw: String = row.get(1)?;
            Ok((sid, raw))
        })?;
        for row in rows {
            let (sid, raw) = row?;
            if let Ok(user) = serde_json::from_str::<UserSummary>(&raw) {
                out.insert(sid, user);
            }
        }
        Ok(out)
    }

    pub fn cache_counts(&self) -> Result<CacheCounts> {
        let conn = self.read_conn()?;
        let projects: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM projects")?
            .query_row([], |r| r.get(0))?;
        let boards: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM boards")?
            .query_row([], |r| r.get(0))?;
        let issues: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM issues")?
            .query_row([], |r| r.get(0))?;
        let spaces: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM spaces")?
            .query_row([], |r| r.get(0))?;
        let pages: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM pages")?
            .query_row([], |r| r.get(0))?;
        Ok(CacheCounts {
            projects: projects.max(0) as usize,
            boards: boards.max(0) as usize,
            issues: issues.max(0) as usize,
            spaces: spaces.max(0) as usize,
            pages: pages.max(0) as usize,
        })
    }

    pub fn cache_counts_for_site(&self, site_id: &str) -> Result<CacheCounts> {
        let conn = self.read_conn()?;
        let projects: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM projects WHERE site_id = ?1")?
            .query_row([site_id], |r| r.get(0))?;
        let boards: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM boards WHERE site_id = ?1")?
            .query_row([site_id], |r| r.get(0))?;
        let issues: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM issues WHERE site_id = ?1")?
            .query_row([site_id], |r| r.get(0))?;
        let spaces: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM spaces WHERE site_id = ?1")?
            .query_row([site_id], |r| r.get(0))?;
        let pages: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM pages WHERE site_id = ?1")?
            .query_row([site_id], |r| r.get(0))?;
        Ok(CacheCounts {
            projects: projects.max(0) as usize,
            boards: boards.max(0) as usize,
            issues: issues.max(0) as usize,
            spaces: spaces.max(0) as usize,
            pages: pages.max(0) as usize,
        })
    }

    /// Cached issue and page counts of one site: the two figures site listings show.
    pub fn issue_and_page_counts_for_site(&self, site_id: &str) -> Result<(usize, usize)> {
        let conn = self.read_conn()?;
        let issues: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM issues WHERE site_id = ?1")?
            .query_row([site_id], |r| r.get(0))?;
        let pages: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM pages WHERE site_id = ?1")?
            .query_row([site_id], |r| r.get(0))?;
        Ok((issues.max(0) as usize, pages.max(0) as usize))
    }
}

fn map_site_record_row(row: &Row<'_>) -> rusqlite::Result<SiteRecord> {
    Ok(SiteRecord {
        site_id: row.get(0)?,
        name: row.get(1)?,
        site_url: row.get(2)?,
        deployment: row.get(3)?,
        enabled: row.get::<_, i32>(4)? != 0,
        last_synced_at: row.get(5)?,
        last_error: row.get(6)?,
    })
}
