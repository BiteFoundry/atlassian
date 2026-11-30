use anyhow::Result;
use rusqlite::{params, Row};

use crate::{
    models::SpaceSummary,
    storage::{db::DEFAULT_SITE_ID, Storage},
};

impl Storage {
    pub fn upsert_spaces(&self, spaces: &[SpaceSummary]) -> Result<()> {
        self.upsert_spaces_for_site(DEFAULT_SITE_ID, spaces)
    }

    pub fn upsert_spaces_for_site(&self, site_id: &str, spaces: &[SpaceSummary]) -> Result<()> {
        if spaces.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "
                INSERT INTO spaces (site_id, key, id, name, space_type, homepage_id, description, web_url, pinned)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                ON CONFLICT(site_id, key) DO UPDATE SET
                    id = excluded.id,
                    name = excluded.name,
                    space_type = excluded.space_type,
                    homepage_id = COALESCE(excluded.homepage_id, spaces.homepage_id),
                    description = COALESCE(excluded.description, spaces.description),
                    web_url = excluded.web_url,
                    pinned = CASE WHEN excluded.pinned != 0 THEN 1 ELSE spaces.pinned END
                ",
            )?;
            for s in spaces {
                stmt.execute(params![
                    site_id,
                    s.key,
                    s.id,
                    s.name,
                    s.space_type,
                    s.homepage_id,
                    s.description,
                    s.web_url,
                    if s.pinned { 1i32 } else { 0i32 },
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_spaces(&self) -> Result<Vec<SpaceSummary>> {
        self.list_spaces_for_site(DEFAULT_SITE_ID)
    }

    pub fn list_spaces_for_site(&self, site_id: &str) -> Result<Vec<SpaceSummary>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT id, key, name, space_type, homepage_id, description, web_url, pinned
            FROM spaces
            WHERE site_id = ?1
            ORDER BY pinned DESC, name COLLATE NOCASE ASC, key ASC
            ",
        )?;
        let rows = stmt.query_map([site_id], |row| map_space_row(row, 0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn list_spaces_all_sites(&self) -> Result<Vec<(String, SpaceSummary)>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "
            SELECT site_id, id, key, name, space_type, homepage_id, description, web_url, pinned
            FROM spaces
            ORDER BY site_id ASC, pinned DESC, name COLLATE NOCASE ASC, key ASC
            ",
        )?;
        let rows = stmt.query_map([], |row| {
            let site_id: String = row.get(0)?;
            let space = map_space_row(row, 1)?;
            Ok((site_id, space))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_space_pinned(&self, key: &str, pinned: bool) -> Result<()> {
        self.set_space_pinned_for_site(DEFAULT_SITE_ID, key, pinned)
    }

    pub fn set_space_pinned_for_site(&self, site_id: &str, key: &str, pinned: bool) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE spaces SET pinned = ?1 WHERE site_id = ?2 AND key = ?3",
            params![if pinned { 1i32 } else { 0i32 }, site_id, key],
        )?;
        Ok(())
    }
}

fn map_space_row(row: &Row<'_>, offset: usize) -> rusqlite::Result<SpaceSummary> {
    Ok(SpaceSummary {
        id: row.get(offset)?,
        key: row.get(offset + 1)?,
        name: row.get(offset + 2)?,
        space_type: row.get(offset + 3)?,
        homepage_id: row.get(offset + 4)?,
        description: row.get(offset + 5)?,
        web_url: row.get(offset + 6)?,
        pinned: row.get::<_, i32>(offset + 7)? != 0,
    })
}
