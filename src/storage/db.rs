//! SQLite WAL initialization via `bitefoundry-sqlite`, `PRAGMA user_version` v1 -> v2
//! migrations, and FTS5 trigram + Korean `<3` char `LIKE` helpers.

use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result};
use bitefoundry_sqlite::{
    build_contextual_snippet as bf_build_contextual_snippet, build_fts5_query, column_exists,
    is_corruption_error, quarantine_corrupt_db, run_migrations, should_use_like_fallback,
    table_exists, user_version, FtsTokenizer, SqlitePool,
};
use rusqlite::{params, Connection, Transaction};

use super::schema::{
    create_v2_schema, has_legacy_v1_schema, migrate_v1_to_v2, BOARD_SPRINTS_TABLE_SQL,
    CACHE_META_TABLE_SQL, SITE_IDENTITIES_TABLE_SQL,
};
use super::Storage;

pub use bitefoundry_sqlite::escape_like;

pub const DEFAULT_SITE_ID: &str = "default";
pub const SCHEMA_VERSION: i32 = 2;

pub fn open_file(path: &Path) -> Result<Storage> {
    match try_open_file(path) {
        Err(err) if is_corruption_error(&err) && path.exists() => {
            let backup = quarantine_corrupt_db(path).map_err(|_| err)?;
            eprintln!("Quarantined corrupt SQLite cache at {}", backup.display());
            try_open_file(path)
        }
        result => result,
    }
}

fn try_open_file(path: &Path) -> Result<Storage> {
    let pool = SqlitePool::open(path)?;
    {
        let mut conn = pool.write_conn();
        init_connection(&mut conn, false)?;
    }
    Ok(Storage { pool })
}

pub fn open_memory() -> Result<Storage> {
    let pool = SqlitePool::open_in_memory()?;
    {
        let mut conn = pool.write_conn();
        init_connection(&mut conn, true)?;
    }
    Ok(Storage { pool })
}

fn is_v2_schema_current(conn: &Connection) -> bool {
    let tables_and_cols_ok: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='cache_meta')
             AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='board_sprints')
             AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='site_identities')
             AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='issues_fts')
             AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='pages_fts')
             AND EXISTS(SELECT 1 FROM pragma_table_info('issues') WHERE name='detail_updated_at')
             AND EXISTS(SELECT 1 FROM pragma_table_info('pages') WHERE name='author_id')
             AND EXISTS(SELECT 1 FROM pragma_table_info('boards') WHERE name='columns_source')
             AND EXISTS(SELECT 1 FROM pragma_table_info('pages') WHERE name='detail_version')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    if !tables_and_cols_ok {
        return false;
    }
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM cache_meta WHERE key = 'fts_rowid_aligned' AND value = '1')
         AND NOT (EXISTS(SELECT 1 FROM sprints) AND NOT EXISTS(SELECT 1 FROM board_sprints))",
        [],
        |row| row.get(0),
    )
    .unwrap_or(false)
}

fn migration_v2(tx: &Transaction<'_>) -> Result<()> {
    if has_legacy_v1_schema(tx)? {
        migrate_v1_to_v2(tx).context("Failed to migrate SQLite schema from v1 to v2")
    } else {
        create_v2_schema(tx)
    }
}

fn init_connection(conn: &mut Connection, is_memory: bool) -> Result<()> {
    let current_version =
        user_version(conn).context("Failed to read SQLite PRAGMA user_version")?;
    let target_version = i64::from(SCHEMA_VERSION);

    if !is_memory && current_version == target_version && is_v2_schema_current(conn) {
        return Ok(());
    }

    if current_version < target_version {
        run_migrations(conn, &[(target_version, migration_v2)])?;
    } else {
        create_v2_schema(conn)?;
    }

    ensure_cache_columns(conn)?;
    ensure_board_sprints(conn)?;
    conn.execute_batch(SITE_IDENTITIES_TABLE_SQL)
        .context("Failed to create site_identities table")?;
    ensure_fts_rowid_aligned(conn)?;

    Ok(())
}

/// Ensures `issues_fts.rowid == issues.rowid` and `pages_fts.rowid == pages.rowid` so FTS5
/// updates and deletes execute in `O(log N)` by `rowid` instead of `O(N)` full scans.
/// Runs at most once on legacy v2 databases and records a marker in `cache_meta`.
fn ensure_fts_rowid_aligned(conn: &Connection) -> Result<()> {
    conn.execute_batch(CACHE_META_TABLE_SQL)
        .context("Failed to create cache_meta table")?;
    let aligned: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM cache_meta WHERE key = 'fts_rowid_aligned' AND value = '1')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    if aligned {
        return Ok(());
    }

    let has_issues: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM issues) OR EXISTS(SELECT 1 FROM issues_fts)",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    let has_pages: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pages) OR EXISTS(SELECT 1 FROM pages_fts)",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);

    let tx = conn
        .unchecked_transaction()
        .context("Failed to begin FTS5 rowid alignment transaction")?;

    if has_issues {
        align_issues_fts(&tx)?;
    }
    if has_pages {
        align_pages_fts(&tx)?;
    }

    tx.execute(
        "INSERT OR REPLACE INTO cache_meta (key, value) VALUES ('fts_rowid_aligned', '1')",
        [],
    )
    .context("Failed to record fts_rowid_aligned marker")?;
    tx.commit()
        .context("Failed to commit FTS5 rowid alignment transaction")?;
    Ok(())
}

fn align_issues_fts(tx: &Transaction<'_>) -> Result<()> {
    let mut preserved: HashMap<(String, String), (String, String)> = HashMap::new();
    if let Ok(mut stmt) =
        tx.prepare("SELECT site_id, issue_key, description_text, labels_text FROM issues_fts")
    {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                (
                    row.get::<_, String>(2).unwrap_or_default(),
                    row.get::<_, String>(3).unwrap_or_default(),
                ),
            ))
        }) {
            for (k, v) in rows.flatten() {
                preserved.insert(k, v);
            }
        }
    }
    tx.execute("DELETE FROM issues_fts", [])
        .context("Failed to clear issues_fts for rowid alignment")?;
    let issue_rows: Vec<(i64, String, String, String, String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT rowid, site_id, key, project_key, summary, description_markdown, labels_json FROM issues",
        )?;
        let mapped = stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        })?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut insert_stmt = tx.prepare(
        "INSERT INTO issues_fts (rowid, site_id, issue_key, project_key, summary, description_text, labels_text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for (rowid, site_id, key, project_key, summary, desc_md, labels_json) in issue_rows {
        let fallback_labels = serde_json::from_str::<Vec<String>>(&labels_json)
            .map(|v| v.join(" "))
            .unwrap_or(labels_json);
        let (desc_text, labels_text) = match preserved.get(&(site_id.clone(), key.clone())) {
            Some((old_desc, old_labels)) => (
                if !old_desc.is_empty() {
                    old_desc.clone()
                } else {
                    desc_md
                },
                if !old_labels.is_empty() {
                    old_labels.clone()
                } else {
                    fallback_labels
                },
            ),
            None => (desc_md, fallback_labels),
        };
        insert_stmt.execute(params![
            rowid,
            site_id,
            key,
            project_key,
            summary,
            desc_text,
            labels_text,
        ])?;
    }
    Ok(())
}

fn align_pages_fts(tx: &Transaction<'_>) -> Result<()> {
    let mut preserved: HashMap<(String, String), String> = HashMap::new();
    if let Ok(mut stmt) = tx.prepare("SELECT site_id, page_id, body_text FROM pages_fts") {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                row.get::<_, String>(2).unwrap_or_default(),
            ))
        }) {
            for (k, v) in rows.flatten() {
                preserved.insert(k, v);
            }
        }
    }
    tx.execute("DELETE FROM pages_fts", [])
        .context("Failed to clear pages_fts for rowid alignment")?;
    let page_rows: Vec<(i64, String, String, String, String, String)> = {
        let mut stmt =
            tx.prepare("SELECT rowid, site_id, id, space_key, title, body_markdown FROM pages")?;
        let mapped = stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut insert_stmt = tx.prepare(
        "INSERT INTO pages_fts (rowid, site_id, page_id, space_key, title, body_text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for (rowid, site_id, page_id, space_key, title, body_md) in page_rows {
        let body_text = preserved
            .get(&(site_id.clone(), page_id.clone()))
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or(body_md);
        insert_stmt.execute(params![
            rowid, site_id, page_id, space_key, title, body_text,
        ])?;
    }
    Ok(())
}

/// Creates `board_sprints` and links every cached sprint to the board stored on its row. Runs on
/// every open and is idempotent, so sprints written by a binary without the table (first upgrade,
/// or a downgrade and re-upgrade) get their link.
fn ensure_board_sprints(conn: &Connection) -> Result<()> {
    conn.execute_batch(BOARD_SPRINTS_TABLE_SQL)
        .context("Failed to create board_sprints table")?;
    if table_exists(conn, "sprints")? {
        conn.execute(
            "INSERT OR IGNORE INTO board_sprints (site_id, board_id, sprint_id)
             SELECT site_id, board_id, id FROM sprints",
            [],
        )
        .context("Failed to backfill board_sprints from sprints")?;
    }
    Ok(())
}

fn ensure_cache_columns(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "pages", "author_id")? {
        conn.execute("ALTER TABLE pages ADD COLUMN author_id TEXT", [])?;
    }
    if !column_exists(conn, "boards", "columns_source")? {
        conn.execute(
            "ALTER TABLE boards ADD COLUMN columns_source TEXT NOT NULL DEFAULT 'unknown'",
            [],
        )?;
    }
    if table_exists(conn, "issues")? && !column_exists(conn, "issues", "detail_updated_at")? {
        conn.execute("ALTER TABLE issues ADD COLUMN detail_updated_at TEXT", [])
            .context("Failed to add detail_updated_at column to issues")?;
    }
    if table_exists(conn, "pages")? && !column_exists(conn, "pages", "detail_version")? {
        conn.execute("ALTER TABLE pages ADD COLUMN detail_version INTEGER", [])
            .context("Failed to add detail_version column to pages")?;
    }
    Ok(())
}

pub(crate) fn build_fts_query(trimmed: &str) -> Option<String> {
    if should_use_like_fallback(trimmed, FtsTokenizer::Trigram) {
        return None;
    }
    build_fts5_query(trimmed)
}

pub(crate) fn build_contextual_snippet(
    title: &str,
    body: &str,
    extra: &str,
    query: &str,
    max_chars: usize,
) -> String {
    let source = if body.split_whitespace().next().is_some() {
        body
    } else if !extra.trim().is_empty() {
        extra
    } else {
        title
    };
    bf_build_contextual_snippet(source, query, max_chars)
}
