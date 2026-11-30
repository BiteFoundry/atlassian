//! SQLite v2 DDL constants and legacy v1 -> v2 schema migration routines.

use std::collections::HashMap;

use anyhow::{Context, Result};
use bitefoundry_sqlite::{column_exists, ensure_fts5_table, table_exists};
use rusqlite::{params, Connection};

use super::db::DEFAULT_SITE_ID;

pub(super) const V2_SITES_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS sites (
    site_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    site_url TEXT NOT NULL,
    deployment TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    last_synced_at TEXT,
    last_error TEXT
);
";

pub(super) const V2_PROJECTS_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS projects (
    site_id TEXT NOT NULL DEFAULT 'default',
    key TEXT NOT NULL,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    project_type TEXT NOT NULL,
    lead_name TEXT,
    avatar_url TEXT,
    pinned INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (site_id, key)
);
";

pub(super) const V2_BOARDS_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS boards (
    site_id TEXT NOT NULL DEFAULT 'default',
    id INTEGER NOT NULL,
    name TEXT NOT NULL,
    board_type TEXT NOT NULL,
    project_key TEXT,
    project_name TEXT,
    columns_json TEXT NOT NULL,
    PRIMARY KEY (site_id, id)
);
";

pub(super) const V2_SPRINTS_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS sprints (
    site_id TEXT NOT NULL DEFAULT 'default',
    id INTEGER NOT NULL,
    board_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    state TEXT NOT NULL,
    start_date TEXT,
    end_date TEXT,
    goal TEXT,
    PRIMARY KEY (site_id, id)
);
";

/// Which boards list which sprints. A sprint shared across boards has one `sprints` row and one
/// link per board. Additive to schema v2: binaries that predate it ignore the table, so it is
/// created and backfilled on open without changing `PRAGMA user_version`.
pub(super) const BOARD_SPRINTS_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS board_sprints (
    site_id   TEXT    NOT NULL DEFAULT 'default',
    board_id  INTEGER NOT NULL,
    sprint_id INTEGER NOT NULL,
    PRIMARY KEY (site_id, board_id, sprint_id)
);
";

/// The signed-in Jira user of each site, saved by `whoami` so `issues --offline --mine` can
/// match assignees without a request. Additive to schema v2 like `board_sprints`.
pub(super) const SITE_IDENTITIES_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS site_identities (
    site_id    TEXT PRIMARY KEY,
    user_json  TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
";

/// Lightweight internal metadata markers (additive to schema v2, e.g., `fts_rowid_aligned`).
pub(super) const CACHE_META_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS cache_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

pub(super) const V2_ISSUES_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS issues (
    site_id TEXT NOT NULL DEFAULT 'default',
    key TEXT NOT NULL,
    id TEXT NOT NULL,
    project_key TEXT NOT NULL,
    board_id INTEGER,
    sprint_id INTEGER,
    summary TEXT NOT NULL,
    status_json TEXT NOT NULL,
    priority_json TEXT,
    issue_type_json TEXT NOT NULL,
    assignee_json TEXT,
    reporter_json TEXT,
    parent_key TEXT,
    parent_summary TEXT,
    labels_json TEXT NOT NULL,
    story_points REAL,
    sprint_name TEXT,
    comment_count INTEGER NOT NULL DEFAULT 0,
    attachment_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    web_url TEXT NOT NULL,
    description_markdown TEXT NOT NULL DEFAULT '',
    detail_json TEXT,
    PRIMARY KEY (site_id, key)
);
";

pub(super) const V2_SAVED_FILTERS_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS saved_filters (
    site_id TEXT NOT NULL DEFAULT 'default',
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    jql TEXT NOT NULL,
    builtin INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (site_id, id)
);
";

pub(super) const V2_SPACES_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS spaces (
    site_id TEXT NOT NULL DEFAULT 'default',
    key TEXT NOT NULL,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    space_type TEXT NOT NULL,
    homepage_id TEXT,
    description TEXT,
    web_url TEXT NOT NULL,
    pinned INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (site_id, key)
);
";

pub(super) const V2_PAGES_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS pages (
    site_id TEXT NOT NULL DEFAULT 'default',
    id TEXT NOT NULL,
    space_id TEXT NOT NULL,
    space_key TEXT NOT NULL,
    parent_id TEXT,
    title TEXT NOT NULL,
    status TEXT NOT NULL,
    version_number INTEGER NOT NULL DEFAULT 1,
    author_name TEXT,
    updated_at TEXT NOT NULL,
    position INTEGER NOT NULL DEFAULT 0,
    has_children INTEGER NOT NULL DEFAULT 0,
    web_url TEXT NOT NULL,
    body_markdown TEXT NOT NULL DEFAULT '',
    detail_json TEXT,
    PRIMARY KEY (site_id, id)
);
";

pub(super) const V2_INDEXES_SQL: &str = "
CREATE INDEX IF NOT EXISTS idx_sprints_board
    ON sprints(site_id, board_id, id DESC);

CREATE INDEX IF NOT EXISTS idx_issues_project_updated
    ON issues(site_id, project_key, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_issues_board_sprint
    ON issues(site_id, board_id, sprint_id, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_issues_updated
    ON issues(updated_at DESC, site_id ASC, key ASC);

CREATE INDEX IF NOT EXISTS idx_pages_space_parent_pos
    ON pages(site_id, space_key, parent_id, position ASC, title ASC);

CREATE INDEX IF NOT EXISTS idx_pages_updated
    ON pages(updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_pages_site_updated
    ON pages(site_id, updated_at DESC);
";

pub(super) const ISSUES_FTS_COLUMNS: &[&str] = &[
    "site_id UNINDEXED",
    "issue_key UNINDEXED",
    "project_key",
    "summary",
    "description_text",
    "labels_text",
];

pub(super) const PAGES_FTS_COLUMNS: &[&str] = &[
    "site_id UNINDEXED",
    "page_id UNINDEXED",
    "space_key",
    "title",
    "body_text",
];

pub(super) fn has_legacy_v1_schema(conn: &Connection) -> Result<bool> {
    const LEGACY_TABLES: &[&str] = &[
        "projects",
        "boards",
        "sprints",
        "issues",
        "saved_filters",
        "spaces",
        "pages",
        "issues_fts",
        "pages_fts",
    ];
    for tbl in LEGACY_TABLES {
        if table_exists(conn, tbl)? && !column_exists(conn, tbl, "site_id")? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn create_v2_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(V2_SITES_TABLE_SQL)
        .context("Failed to create sites table")?;
    conn.execute_batch(V2_PROJECTS_TABLE_SQL)
        .context("Failed to create projects table")?;
    conn.execute_batch(V2_BOARDS_TABLE_SQL)
        .context("Failed to create boards table")?;
    conn.execute_batch(V2_SPRINTS_TABLE_SQL)
        .context("Failed to create sprints table")?;
    conn.execute_batch(V2_ISSUES_TABLE_SQL)
        .context("Failed to create issues table")?;
    conn.execute_batch(V2_SAVED_FILTERS_TABLE_SQL)
        .context("Failed to create saved_filters table")?;
    conn.execute_batch(V2_SPACES_TABLE_SQL)
        .context("Failed to create spaces table")?;
    conn.execute_batch(V2_PAGES_TABLE_SQL)
        .context("Failed to create pages table")?;
    conn.execute_batch(V2_INDEXES_SQL)
        .context("Failed to create SQLite v2 indexes")?;

    ensure_fts5_table(conn, "issues_fts", ISSUES_FTS_COLUMNS, None, None)
        .context("Failed to create FTS5 virtual table (issues_fts)")?;
    ensure_fts5_table(conn, "pages_fts", PAGES_FTS_COLUMNS, None, None)
        .context("Failed to create FTS5 virtual table (pages_fts)")?;

    seed_builtin_filters(conn)?;
    Ok(())
}

pub(super) fn migrate_v1_to_v2(conn: &Connection) -> Result<()> {
    conn.execute_batch(V2_SITES_TABLE_SQL)
        .context("Failed to create sites table during migration")?;

    migrate_table_if_v1(
        conn,
        "projects",
        V2_PROJECTS_TABLE_SQL,
        "key, id, name, project_type, lead_name, avatar_url, pinned",
    )?;
    migrate_table_if_v1(
        conn,
        "boards",
        V2_BOARDS_TABLE_SQL,
        "id, name, board_type, project_key, project_name, columns_json",
    )?;
    migrate_table_if_v1(
        conn,
        "sprints",
        V2_SPRINTS_TABLE_SQL,
        "id, board_id, name, state, start_date, end_date, goal",
    )?;
    migrate_table_if_v1(
        conn,
        "issues",
        V2_ISSUES_TABLE_SQL,
        "key, id, project_key, board_id, sprint_id, summary, status_json, priority_json, \
         issue_type_json, assignee_json, reporter_json, parent_key, parent_summary, labels_json, \
         story_points, sprint_name, comment_count, attachment_count, created_at, updated_at, \
         web_url, description_markdown, detail_json",
    )?;
    migrate_table_if_v1(
        conn,
        "saved_filters",
        V2_SAVED_FILTERS_TABLE_SQL,
        "id, name, jql, builtin",
    )?;
    migrate_table_if_v1(
        conn,
        "spaces",
        V2_SPACES_TABLE_SQL,
        "key, id, name, space_type, homepage_id, description, web_url, pinned",
    )?;
    migrate_table_if_v1(
        conn,
        "pages",
        V2_PAGES_TABLE_SQL,
        "id, space_id, space_key, parent_id, title, status, version_number, author_name, \
         updated_at, position, has_children, web_url, body_markdown, detail_json",
    )?;

    conn.execute_batch(V2_INDEXES_SQL)
        .context("Failed to create v2 indexes during migration")?;

    migrate_issues_fts_if_v1(conn)?;
    migrate_pages_fts_if_v1(conn)?;

    seed_builtin_filters(conn)?;
    Ok(())
}

fn migrate_table_if_v1(
    conn: &Connection,
    table_name: &str,
    v2_create_sql: &str,
    v1_columns: &str,
) -> Result<()> {
    if table_exists(conn, table_name)? && !column_exists(conn, table_name, "site_id")? {
        let old_name = format!("_v1_migrating_{table_name}");
        conn.execute_batch(&format!(
            "DROP TABLE IF EXISTS {old_name}; ALTER TABLE {table_name} RENAME TO {old_name};"
        ))
        .with_context(|| format!("Failed to rename legacy v1 table `{table_name}`"))?;
        conn.execute_batch(v2_create_sql)
            .with_context(|| format!("Failed to create v2 table `{table_name}`"))?;
        let copy_sql = format!(
            "INSERT INTO {table_name} (site_id, {v1_columns}) \
             SELECT ?1, {v1_columns} FROM {old_name}"
        );
        conn.execute(&copy_sql, [DEFAULT_SITE_ID])
            .with_context(|| format!("Failed to copy v1 rows into v2 table `{table_name}`"))?;
        conn.execute_batch(&format!("DROP TABLE {old_name};"))
            .with_context(|| format!("Failed to drop temporary table `{old_name}`"))?;
    } else {
        conn.execute_batch(v2_create_sql)
            .with_context(|| format!("Failed to ensure v2 table `{table_name}`"))?;
    }
    Ok(())
}

fn migrate_issues_fts_if_v1(conn: &Connection) -> Result<()> {
    let exists = table_exists(conn, "issues_fts")?;
    let needs_rebuild = !exists || !column_exists(conn, "issues_fts", "site_id")?;
    if !needs_rebuild {
        return Ok(());
    }

    let mut preserved: HashMap<String, (String, String)> = HashMap::new();
    if exists {
        if let Ok(mut stmt) =
            conn.prepare("SELECT issue_key, description_text, labels_text FROM issues_fts")
        {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1).unwrap_or_default(),
                    row.get::<_, String>(2).unwrap_or_default(),
                ))
            }) {
                for row in rows.flatten() {
                    preserved.insert(row.0, (row.1, row.2));
                }
            }
        }
        conn.execute_batch("DROP TABLE IF EXISTS issues_fts;")
            .context("Failed to drop legacy v1 issues_fts table")?;
    }

    ensure_fts5_table(conn, "issues_fts", ISSUES_FTS_COLUMNS, None, None)
        .context("Failed to create FTS5 virtual table (issues_fts)")?;

    let mut select_stmt = conn.prepare(
        "SELECT rowid, site_id, key, project_key, summary, description_markdown, labels_json FROM issues",
    )?;
    let issues_rows: Vec<(i64, String, String, String, String, String, String)> = select_stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut insert_stmt = conn.prepare(
        "
        INSERT INTO issues_fts (rowid, site_id, issue_key, project_key, summary, description_text, labels_text)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
        ",
    )?;

    for (rowid, site_id, key, project_key, summary, desc_md, labels_json) in issues_rows {
        let fallback_labels = serde_json::from_str::<Vec<String>>(&labels_json)
            .map(|v| v.join(" "))
            .unwrap_or_else(|_| labels_json.clone());
        let (desc_text, labels_text) = if site_id == DEFAULT_SITE_ID {
            if let Some((old_desc, old_labels)) = preserved.get(&key) {
                let d = if !old_desc.is_empty() {
                    old_desc.clone()
                } else {
                    desc_md
                };
                let l = if !old_labels.is_empty() {
                    old_labels.clone()
                } else {
                    fallback_labels
                };
                (d, l)
            } else {
                (desc_md, fallback_labels)
            }
        } else {
            (desc_md, fallback_labels)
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

fn migrate_pages_fts_if_v1(conn: &Connection) -> Result<()> {
    let exists = table_exists(conn, "pages_fts")?;
    let needs_rebuild = !exists || !column_exists(conn, "pages_fts", "site_id")?;
    if !needs_rebuild {
        return Ok(());
    }

    let mut preserved: HashMap<String, String> = HashMap::new();
    if exists {
        if let Ok(mut stmt) = conn.prepare("SELECT page_id, body_text FROM pages_fts") {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1).unwrap_or_default(),
                ))
            }) {
                for row in rows.flatten() {
                    preserved.insert(row.0, row.1);
                }
            }
        }
        conn.execute_batch("DROP TABLE IF EXISTS pages_fts;")
            .context("Failed to drop legacy v1 pages_fts table")?;
    }

    ensure_fts5_table(conn, "pages_fts", PAGES_FTS_COLUMNS, None, None)
        .context("Failed to create FTS5 virtual table (pages_fts)")?;

    let mut select_stmt =
        conn.prepare("SELECT rowid, site_id, id, space_key, title, body_markdown FROM pages")?;
    let pages_rows: Vec<(i64, String, String, String, String, String)> = select_stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut insert_stmt = conn.prepare(
        "
        INSERT INTO pages_fts (rowid, site_id, page_id, space_key, title, body_text)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        ",
    )?;

    for (rowid, site_id, page_id, space_key, title, body_md) in pages_rows {
        let body_text = if site_id == DEFAULT_SITE_ID {
            preserved
                .get(&page_id)
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or(body_md)
        } else {
            body_md
        };
        insert_stmt.execute(params![
            rowid, site_id, page_id, space_key, title, body_text
        ])?;
    }

    Ok(())
}

fn seed_builtin_filters(conn: &Connection) -> Result<()> {
    let builtins = [
        (
            "my_open",
            "Assigned to me (open)",
            "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC",
        ),
        (
            "reported",
            "Reported by me",
            "reporter = currentUser() ORDER BY updated DESC",
        ),
        (
            "recent",
            "Recently updated (7d)",
            "updated >= -7d ORDER BY updated DESC",
        ),
        (
            "all_open",
            "All open",
            "statusCategory != Done ORDER BY updated DESC",
        ),
    ];

    let mut stmt = conn.prepare(
        "INSERT OR IGNORE INTO saved_filters (site_id, id, name, jql, builtin) VALUES (?1, ?2, ?3, ?4, 1)",
    )?;
    for (id, name, jql) in builtins {
        stmt.execute(params![DEFAULT_SITE_ID, id, name, jql])?;
    }
    Ok(())
}
