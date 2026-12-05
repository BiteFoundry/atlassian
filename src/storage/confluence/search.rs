use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{params, Connection, Row, ToSql};

use crate::{
    models::{SearchHitKind, UnifiedSearchHit},
    storage::{
        db::{build_contextual_snippet, build_fts_query, escape_like},
        Storage,
    },
};

impl Storage {
    pub fn search_pages(&self, query: &str, limit: usize) -> Result<Vec<UnifiedSearchHit>> {
        let scoped = self.search_pages_scoped(query, None, limit)?;
        Ok(scoped.into_iter().map(|(_, hit)| hit).collect())
    }

    pub fn search_pages_scoped(
        &self,
        query: &str,
        site_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, UnifiedSearchHit)>> {
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.read_conn()?;
        let mut results: Vec<(String, UnifiedSearchHit)> = Vec::new();
        let mut seen = HashSet::<(String, String)>::new();

        let fts_q = build_fts_query(trimmed);
        if let Some(ref fts_q) = fts_q {
            if let Ok(fts_hits) = run_page_fts_search(&conn, fts_q, trimmed, site_id, limit) {
                for (sid, hit) in fts_hits {
                    if seen.insert((sid.clone(), hit.id_or_key.clone())) {
                        results.push((sid, hit));
                    }
                }
            }
        }

        // Only fall back to full-table LIKE scan when the query has a <3-char CJK/short token
        // (so FTS5 trigram cannot index it) or when FTS5 returned 0 hits.
        if fts_q.is_none() || results.is_empty() {
            let like_hits = run_page_like_search(&conn, trimmed, site_id, limit)?;
            for (sid, hit) in like_hits {
                if seen.insert((sid.clone(), hit.id_or_key.clone())) {
                    results.push((sid, hit));
                    if results.len() >= limit {
                        break;
                    }
                }
            }
        }

        results.truncate(limit);
        Ok(results)
    }
}

fn run_page_fts_search(
    conn: &Connection,
    fts_query: &str,
    raw_query: &str,
    site_id: Option<&str>,
    limit: usize,
) -> Result<Vec<(String, UnifiedSearchHit)>> {
    if let Some(sid) = site_id {
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                p.site_id,
                p.id,
                p.space_key,
                p.title,
                p.body_markdown,
                p.version_number,
                p.updated_at,
                p.web_url
            FROM pages_fts f
            JOIN pages p ON p.rowid = f.rowid
            WHERE pages_fts MATCH ?1 AND p.site_id = ?2
            ORDER BY p.updated_at DESC, p.site_id ASC, p.title COLLATE NOCASE ASC
            LIMIT ?3
            ",
        )?;
        let rows = stmt.query_map(params![fts_query, sid, limit as i64], |row| {
            map_page_hit_row(row, raw_query)
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    } else {
        let mut stmt = conn.prepare_cached(
            "
            SELECT
                p.site_id,
                p.id,
                p.space_key,
                p.title,
                p.body_markdown,
                p.version_number,
                p.updated_at,
                p.web_url
            FROM pages_fts f
            JOIN pages p ON p.rowid = f.rowid
            WHERE pages_fts MATCH ?1
            ORDER BY p.updated_at DESC, p.site_id ASC, p.title COLLATE NOCASE ASC
            LIMIT ?2
            ",
        )?;
        let rows = stmt.query_map(params![fts_query, limit as i64], |row| {
            map_page_hit_row(row, raw_query)
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

fn run_page_like_search(
    conn: &Connection,
    raw_query: &str,
    site_id: Option<&str>,
    limit: usize,
) -> Result<Vec<(String, UnifiedSearchHit)>> {
    let tokens: Vec<String> = raw_query
        .split_whitespace()
        .map(|t| format!("%{}%", escape_like(&t.to_lowercase())))
        .collect();
    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    let mut clauses = Vec::with_capacity(tokens.len() + 1);
    for idx in 0..tokens.len() {
        let p = idx + 1;
        clauses.push(format!(
            "LOWER(id || ' ' || space_key || ' ' || title || ' ' || body_markdown) LIKE ?{p} ESCAPE '\\'"
        ));
    }

    let mut next_param = tokens.len() + 1;
    if site_id.is_some() {
        clauses.push(format!("site_id = ?{next_param}"));
        next_param += 1;
    }
    let limit_idx = next_param;

    let sql = format!(
        "
        SELECT
            site_id,
            id,
            space_key,
            title,
            body_markdown,
            version_number,
            updated_at,
            web_url
        FROM pages
        WHERE {}
        ORDER BY updated_at DESC, site_id ASC, title COLLATE NOCASE ASC
        LIMIT ?{limit_idx}
        ",
        clauses.join(" AND ")
    );

    let mut stmt = conn.prepare_cached(&sql)?;
    let limit_val = limit as i64;
    let mut dyn_params: Vec<&dyn ToSql> = Vec::with_capacity(tokens.len() + 2);
    for tok in &tokens {
        dyn_params.push(tok);
    }
    if let Some(ref sid) = site_id {
        dyn_params.push(sid);
    }
    dyn_params.push(&limit_val);

    let rows = stmt.query_map(dyn_params.as_slice(), |row| {
        map_page_hit_row(row, raw_query)
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn map_page_hit_row(
    row: &Row<'_>,
    raw_query: &str,
) -> rusqlite::Result<(String, UnifiedSearchHit)> {
    let site_id: String = row.get(0)?;
    let id: String = row.get(1)?;
    let space_key: String = row.get(2)?;
    let title: String = row.get(3)?;
    let body: String = row.get(4)?;
    let version: i32 = row.get(5)?;
    let updated_at: String = row.get(6)?;
    let web_url: String = row.get(7)?;

    let snippet = build_contextual_snippet(&title, &body, &space_key, raw_query, 120);

    Ok((
        site_id,
        UnifiedSearchHit {
            kind: SearchHitKind::ConfluencePage,
            id_or_key: id,
            container: space_key,
            title,
            snippet,
            status_or_version: format!("v{version}"),
            updated_at,
            web_url,
        },
    ))
}
