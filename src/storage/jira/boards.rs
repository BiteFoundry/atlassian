use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{params, Row};

use crate::{
    models::{BoardColumn, BoardSummary, IssueSummary, ListPage, SprintSummary},
    storage::{db::DEFAULT_SITE_ID, Storage},
};

use super::issues::map_issue_summary_row;

impl Storage {
    pub fn upsert_boards(&self, boards: &[BoardSummary]) -> Result<()> {
        self.upsert_boards_for_site(DEFAULT_SITE_ID, boards)
    }

    pub fn upsert_boards_for_site(&self, site_id: &str, boards: &[BoardSummary]) -> Result<()> {
        if boards.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "
                INSERT INTO boards (site_id, id, name, board_type, project_key, project_name, columns_json, columns_source)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7,
                        CASE WHEN ?7 = '[]' THEN 'unknown' WHEN ?8 THEN 'fallback' ELSE 'config' END)
                ON CONFLICT(site_id, id) DO UPDATE SET
                    name = excluded.name,
                    board_type = excluded.board_type,
                    project_key = COALESCE(excluded.project_key, boards.project_key),
                    project_name = COALESCE(excluded.project_name, boards.project_name),
                    columns_source = CASE WHEN excluded.columns_json != '[]' THEN excluded.columns_source ELSE boards.columns_source END,
                    columns_json = CASE
                        WHEN excluded.columns_json != '[]' THEN excluded.columns_json
                        ELSE boards.columns_json
                    END
                ",
            )?;
            for b in boards {
                let columns_json = serde_json::to_string(&b.columns)?;
                stmt.execute(params![
                    site_id,
                    b.id,
                    b.name,
                    b.board_type,
                    b.project_key,
                    b.project_name,
                    columns_json,
                    b.columns_fallback,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_boards(&self, project_key: Option<&str>) -> Result<Vec<BoardSummary>> {
        self.list_boards_for_site(DEFAULT_SITE_ID, project_key)
    }

    pub fn list_boards_for_site(
        &self,
        site_id: &str,
        project_key: Option<&str>,
    ) -> Result<Vec<BoardSummary>> {
        let conn = self.read_conn()?;
        if let Some(pk) = project_key {
            let mut stmt = conn.prepare_cached(
                "
                SELECT id, name, board_type, project_key, project_name, columns_json, columns_source
                FROM boards
                WHERE site_id = ?1 AND project_key = ?2
                ORDER BY name COLLATE NOCASE ASC, id ASC
                ",
            )?;
            let rows = stmt.query_map(params![site_id, pk], |row| map_board_row(row, 0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        } else {
            let mut stmt = conn.prepare_cached(
                "
                SELECT id, name, board_type, project_key, project_name, columns_json, columns_source
                FROM boards
                WHERE site_id = ?1
                ORDER BY name COLLATE NOCASE ASC, id ASC
                ",
            )?;
            let rows = stmt.query_map([site_id], |row| map_board_row(row, 0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        }
    }

    pub fn list_boards_all_sites(
        &self,
        project_key: Option<&str>,
    ) -> Result<Vec<(String, BoardSummary)>> {
        let conn = self.read_conn()?;
        if let Some(pk) = project_key {
            let mut stmt = conn.prepare_cached(
                "
                SELECT site_id, id, name, board_type, project_key, project_name, columns_json, columns_source
                FROM boards
                WHERE project_key = ?1
                ORDER BY site_id ASC, name COLLATE NOCASE ASC, id ASC
                ",
            )?;
            let rows = stmt.query_map([pk], |row| {
                let site_id: String = row.get(0)?;
                let board = map_board_row(row, 1)?;
                Ok((site_id, board))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        } else {
            let mut stmt = conn.prepare_cached(
                "
                SELECT site_id, id, name, board_type, project_key, project_name, columns_json, columns_source
                FROM boards
                ORDER BY site_id ASC, name COLLATE NOCASE ASC, id ASC
                ",
            )?;
            let rows = stmt.query_map([], |row| {
                let site_id: String = row.get(0)?;
                let board = map_board_row(row, 1)?;
                Ok((site_id, board))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        }
    }

    pub fn upsert_sprints(&self, sprints: &[SprintSummary]) -> Result<()> {
        self.upsert_sprints_for_site(DEFAULT_SITE_ID, sprints)
    }

    pub fn upsert_sprints_for_site(&self, site_id: &str, sprints: &[SprintSummary]) -> Result<()> {
        if sprints.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "
                INSERT INTO sprints (site_id, id, board_id, name, state, start_date, end_date, goal)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                ON CONFLICT(site_id, id) DO UPDATE SET
                    board_id = excluded.board_id,
                    name = excluded.name,
                    state = excluded.state,
                    start_date = COALESCE(excluded.start_date, sprints.start_date),
                    end_date = COALESCE(excluded.end_date, sprints.end_date),
                    goal = COALESCE(excluded.goal, sprints.goal)
                ",
            )?;
            let mut link = tx.prepare_cached(
                "INSERT OR IGNORE INTO board_sprints (site_id, board_id, sprint_id) VALUES (?1, ?2, ?3)",
            )?;
            for s in sprints {
                // `sprints.board_id` holds the owning board; `board_sprints` records every board
                // the sprint is listed under, so a shared sprint shows up on each of them.
                let home_board_id = s.origin_board_id.unwrap_or(s.board_id);
                stmt.execute(params![
                    site_id,
                    s.id,
                    home_board_id,
                    s.name,
                    s.state,
                    s.start_date,
                    s.end_date,
                    s.goal,
                ])?;
                link.execute(params![site_id, s.board_id, s.id])?;
                if home_board_id != s.board_id {
                    link.execute(params![site_id, home_board_id, s.id])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_sprints(&self, board_id: i64) -> Result<Vec<SprintSummary>> {
        self.list_sprints_for_site(DEFAULT_SITE_ID, board_id)
    }

    /// Lists the sprints linked to `board_id`, including sprints owned by another board. Each
    /// result reports `board_id` as the queried board and `origin_board_id` as the board stored
    /// on the sprint row.
    pub fn list_sprints_for_site(
        &self,
        site_id: &str,
        board_id: i64,
    ) -> Result<Vec<SprintSummary>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT s.id, s.board_id, s.name, s.state, s.start_date, s.end_date, s.goal
            FROM sprints s
            JOIN board_sprints bs ON bs.site_id = s.site_id AND bs.sprint_id = s.id
            WHERE s.site_id = ?1 AND bs.board_id = ?2
            ORDER BY
                CASE s.state WHEN 'active' THEN 0 WHEN 'future' THEN 1 ELSE 2 END,
                s.id DESC
            ",
        )?;
        let rows = stmt.query_map(params![site_id, board_id], |row| {
            Ok(SprintSummary {
                id: row.get(0)?,
                board_id,
                origin_board_id: Some(row.get(1)?),
                name: row.get(2)?,
                state: row.get(3)?,
                start_date: row.get(4)?,
                end_date: row.get(5)?,
                goal: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Detaches cached issues of `(site_id, board_id, sprint_id)` that are absent from a complete
    /// board/sprint snapshot, and returns how many were detached. A sprint-scoped prune clears
    /// the issue's sprint; a board-scoped prune (`sprint_id == None`) clears its board. The issue
    /// row, its cached detail and its search entry stay. Never touches other sites or boards.
    pub fn prune_board_issues_for_site(
        &self,
        site_id: &str,
        board_id: i64,
        sprint_id: Option<i64>,
        keep_keys: &[String],
    ) -> Result<usize> {
        let keep: HashSet<&str> = keep_keys.iter().map(String::as_str).collect();
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let existing_keys: Vec<String> = if let Some(sid) = sprint_id {
            let mut stmt = tx.prepare(
                "SELECT key FROM issues WHERE site_id = ?1 AND board_id = ?2 AND sprint_id = ?3",
            )?;
            let rows = stmt.query_map(params![site_id, board_id, sid], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            let mut stmt =
                tx.prepare("SELECT key FROM issues WHERE site_id = ?1 AND board_id = ?2")?;
            let rows = stmt.query_map(params![site_id, board_id], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        let mut detached = 0usize;
        for key in existing_keys {
            if !keep.contains(key.as_str()) {
                detached += if let Some(sid) = sprint_id {
                    tx.execute(
                        "UPDATE issues SET sprint_id = NULL, sprint_name = NULL WHERE site_id = ?1 AND key = ?2 AND sprint_id = ?3",
                        params![site_id, &key, sid],
                    )?
                } else {
                    tx.execute(
                        "UPDATE issues SET board_id = NULL WHERE site_id = ?1 AND key = ?2 AND board_id = ?3",
                        params![site_id, &key, board_id],
                    )?
                };
            }
        }
        tx.commit()?;
        Ok(detached)
    }

    /// Stores one fetched page. Prunes only when it is a first page the source marked as the last.
    pub fn record_board_issues_page_for_site(
        &self,
        site_id: &str,
        board_id: i64,
        sprint_id: Option<i64>,
        page: &ListPage<IssueSummary>,
        first_page: bool,
    ) -> Result<()> {
        self.upsert_board_issues_for_site(site_id, board_id, sprint_id, &page.items)?;
        if first_page && page.has_more == Some(false) {
            let keep: Vec<String> = page.items.iter().map(|i| i.key.clone()).collect();
            self.prune_board_issues_for_site(site_id, board_id, sprint_id, &keep)?;
        }
        Ok(())
    }

    pub fn list_board_issues(
        &self,
        board_id: i64,
        sprint_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<IssueSummary>> {
        self.list_board_issues_for_site(DEFAULT_SITE_ID, board_id, sprint_id, limit)
    }

    pub fn list_board_issues_for_site(
        &self,
        site_id: &str,
        board_id: i64,
        sprint_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<IssueSummary>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.read_conn()?;
        if let Some(sid) = sprint_id {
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
                  AND sprint_id = ?2
                  AND (
                      board_id = ?3
                      OR board_id IS NULL
                      OR sprint_id IN (SELECT id FROM sprints WHERE site_id = ?1 AND board_id = ?3)
                  )
                ORDER BY updated_at DESC, key ASC
                LIMIT ?4
                ",
            )?;
            let rows = stmt.query_map(params![site_id, sid, board_id, limit as i64], |row| {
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
                  AND (
                      board_id = ?2
                      OR sprint_id IN (SELECT id FROM sprints WHERE site_id = ?1 AND board_id = ?2)
                      OR (
                          board_id IS NULL
                          AND project_key = (SELECT project_key FROM boards WHERE site_id = ?1 AND id = ?2)
                      )
                  )
                ORDER BY updated_at DESC, key ASC
                LIMIT ?3
                ",
            )?;
            let rows = stmt.query_map(params![site_id, board_id, limit as i64], |row| {
                map_issue_summary_row(row, 0)
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        }
    }
}

fn map_board_row(row: &Row<'_>, offset: usize) -> rusqlite::Result<BoardSummary> {
    let columns_json: String = row.get(offset + 5)?;
    let source: String = row.get(offset + 6)?;
    // Pre-migration columns may be synthetic. Leave them empty to trigger a fresh lookup.
    let columns: Vec<BoardColumn> = match source.as_str() {
        "unknown" => Vec::new(),
        _ => serde_json::from_str(&columns_json).unwrap_or_default(),
    };
    Ok(BoardSummary {
        id: row.get(offset)?,
        name: row.get(offset + 1)?,
        board_type: row.get(offset + 2)?,
        project_key: row.get(offset + 3)?,
        project_name: row.get(offset + 4)?,
        columns,
        columns_fallback: source == "fallback",
    })
}
