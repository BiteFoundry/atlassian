use anyhow::Result;
use rusqlite::{params, Row};

use crate::{
    models::{ProjectSummary, SavedFilter},
    storage::{db::DEFAULT_SITE_ID, Storage},
};

impl Storage {
    pub fn upsert_projects(&self, projects: &[ProjectSummary]) -> Result<()> {
        self.upsert_projects_for_site(DEFAULT_SITE_ID, projects)
    }

    pub fn upsert_projects_for_site(
        &self,
        site_id: &str,
        projects: &[ProjectSummary],
    ) -> Result<()> {
        if projects.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "
                INSERT INTO projects (site_id, key, id, name, project_type, lead_name, avatar_url, pinned)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                ON CONFLICT(site_id, key) DO UPDATE SET
                    id = excluded.id,
                    name = excluded.name,
                    project_type = excluded.project_type,
                    lead_name = COALESCE(excluded.lead_name, projects.lead_name),
                    avatar_url = COALESCE(excluded.avatar_url, projects.avatar_url),
                    pinned = CASE WHEN excluded.pinned != 0 THEN 1 ELSE projects.pinned END
                ",
            )?;
            for p in projects {
                stmt.execute(params![
                    site_id,
                    p.key,
                    p.id,
                    p.name,
                    p.project_type,
                    p.lead_name,
                    p.avatar_url,
                    if p.pinned { 1i32 } else { 0i32 },
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_projects(&self) -> Result<Vec<ProjectSummary>> {
        self.list_projects_for_site(DEFAULT_SITE_ID)
    }

    pub fn list_projects_for_site(&self, site_id: &str) -> Result<Vec<ProjectSummary>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT id, key, name, project_type, lead_name, avatar_url, pinned
            FROM projects
            WHERE site_id = ?1
            ORDER BY pinned DESC, name COLLATE NOCASE ASC, key ASC
            ",
        )?;
        let rows = stmt.query_map([site_id], |row| map_project_row(row, 0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn list_projects_all_sites(&self) -> Result<Vec<(String, ProjectSummary)>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT site_id, id, key, name, project_type, lead_name, avatar_url, pinned
            FROM projects
            ORDER BY site_id ASC, pinned DESC, name COLLATE NOCASE ASC, key ASC
            ",
        )?;
        let rows = stmt.query_map([], |row| {
            let site_id: String = row.get(0)?;
            let project = map_project_row(row, 1)?;
            Ok((site_id, project))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_project_pinned(&self, key: &str, pinned: bool) -> Result<()> {
        self.set_project_pinned_for_site(DEFAULT_SITE_ID, key, pinned)
    }

    pub fn set_project_pinned_for_site(
        &self,
        site_id: &str,
        key: &str,
        pinned: bool,
    ) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE projects SET pinned = ?1 WHERE site_id = ?2 AND key = ?3",
            params![if pinned { 1i32 } else { 0i32 }, site_id, key],
        )?;
        Ok(())
    }

    pub fn upsert_saved_filters_for_site(
        &self,
        site_id: &str,
        filters: &[SavedFilter],
    ) -> Result<()> {
        if filters.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "
                INSERT INTO saved_filters (site_id, id, name, jql, builtin)
                VALUES (?1, ?2, ?3, ?4, ?5)
                ON CONFLICT(site_id, id) DO UPDATE SET
                    name = excluded.name,
                    jql = excluded.jql,
                    builtin = CASE WHEN saved_filters.builtin != 0 THEN 1 ELSE excluded.builtin END
                ",
            )?;
            for f in filters {
                stmt.execute(params![
                    site_id,
                    f.id,
                    f.name,
                    f.jql,
                    if f.builtin { 1i32 } else { 0i32 },
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_saved_filters(&self) -> Result<Vec<SavedFilter>> {
        self.list_saved_filters_for_site(DEFAULT_SITE_ID)
    }

    pub fn list_saved_filters_for_site(&self, site_id: &str) -> Result<Vec<SavedFilter>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT id, name, jql, builtin
            FROM saved_filters
            WHERE site_id = ?1
            ORDER BY builtin DESC, name COLLATE NOCASE ASC, id ASC
            ",
        )?;
        let rows = stmt.query_map([site_id], |row| {
            Ok(SavedFilter {
                id: row.get(0)?,
                name: row.get(1)?,
                jql: row.get(2)?,
                builtin: row.get::<_, i32>(3)? != 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

fn map_project_row(row: &Row<'_>, offset: usize) -> rusqlite::Result<ProjectSummary> {
    Ok(ProjectSummary {
        id: row.get(offset)?,
        key: row.get(offset + 1)?,
        name: row.get(offset + 2)?,
        project_type: row.get(offset + 3)?,
        lead_name: row.get(offset + 4)?,
        avatar_url: row.get(offset + 5)?,
        pinned: row.get::<_, i32>(offset + 6)? != 0,
    })
}
