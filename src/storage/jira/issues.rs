use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::{
    models::{IssuePriority, IssueStatus, IssueSummary, IssueType, UserSummary},
    storage::{db::DEFAULT_SITE_ID, Storage},
};

impl Storage {
    pub fn upsert_issues(&self, issues: &[IssueSummary]) -> Result<()> {
        self.upsert_issues_for_site(DEFAULT_SITE_ID, issues)
    }

    pub fn upsert_issues_for_site(&self, site_id: &str, issues: &[IssueSummary]) -> Result<()> {
        self.upsert_issues_inner(site_id, None, None, issues)
    }

    /// Upserts issues retrieved from a specific Agile board/sprint context.
    pub fn upsert_board_issues(
        &self,
        board_id: i64,
        sprint_id: Option<i64>,
        issues: &[IssueSummary],
    ) -> Result<()> {
        self.upsert_board_issues_for_site(DEFAULT_SITE_ID, board_id, sprint_id, issues)
    }

    pub fn upsert_board_issues_for_site(
        &self,
        site_id: &str,
        board_id: i64,
        sprint_id: Option<i64>,
        issues: &[IssueSummary],
    ) -> Result<()> {
        self.upsert_issues_inner(site_id, Some(board_id), sprint_id, issues)
    }

    fn upsert_issues_inner(
        &self,
        site_id: &str,
        board_id: Option<i64>,
        default_sprint_id: Option<i64>,
        issues: &[IssueSummary],
    ) -> Result<()> {
        if issues.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        {
            for issue in issues {
                let eff_sprint_id = issue.sprint_id.or(default_sprint_id);
                let applied = upsert_issue_row(&tx, site_id, issue, board_id, eff_sprint_id)?;
                if !applied {
                    continue;
                }
                let existing_desc: String = tx
                    .query_row(
                        "SELECT description_markdown FROM issues WHERE site_id = ?1 AND key = ?2",
                        params![site_id, &issue.key],
                        |r| r.get(0),
                    )
                    .unwrap_or_default();
                refresh_issue_fts(
                    &tx,
                    site_id,
                    &issue.key,
                    &issue.project_key,
                    &issue.summary,
                    &existing_desc,
                    &issue.labels.join(" "),
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Upserts a lightweight revision `IssueSummary` for `site_id`, preserving previously cached
    /// `comment_count` and `attachment_count` when the revision payload omitted those collections.
    pub fn upsert_issue_revision_for_site(
        &self,
        site_id: &str,
        issue: &IssueSummary,
    ) -> Result<bool> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let applied = {
            let mut merged = issue.clone();
            if let Some((prev_comments, prev_atts)) = tx
                .query_row(
                    "SELECT comment_count, attachment_count FROM issues WHERE site_id = ?1 AND key = ?2",
                    params![site_id, &issue.key],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()?
            {
                if merged.comment_count == 0 && prev_comments > 0 {
                    merged.comment_count = prev_comments as usize;
                }
                if merged.attachment_count == 0 && prev_atts > 0 {
                    merged.attachment_count = prev_atts as usize;
                }
            }
            let ok = upsert_issue_row(&tx, site_id, &merged, None, merged.sprint_id)?;
            if ok {
                let existing_desc: String = tx
                    .query_row(
                        "SELECT description_markdown FROM issues WHERE site_id = ?1 AND key = ?2",
                        params![site_id, &merged.key],
                        |r| r.get(0),
                    )
                    .unwrap_or_default();
                refresh_issue_fts(
                    &tx,
                    site_id,
                    &merged.key,
                    &merged.project_key,
                    &merged.summary,
                    &existing_desc,
                    &merged.labels.join(" "),
                )?;
            }
            ok
        };
        tx.commit()?;
        Ok(applied)
    }

    pub fn delete_issue(&self, key: &str) -> Result<()> {
        self.delete_issue_for_site(DEFAULT_SITE_ID, key)
    }

    pub fn delete_issue_for_site(&self, site_id: &str, key: &str) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        tx.prepare_cached(
            "DELETE FROM issues_fts WHERE rowid = (SELECT rowid FROM issues WHERE site_id = ?1 AND key = ?2)",
        )?
        .execute(params![site_id, key])?;
        tx.prepare_cached("DELETE FROM issues WHERE site_id = ?1 AND key = ?2")?
            .execute(params![site_id, key])?;
        tx.commit()?;
        Ok(())
    }
}

pub(crate) fn compare_updated_at(incoming: &str, existing: &str) -> std::cmp::Ordering {
    let inc = incoming.trim();
    let ex = existing.trim();
    if ex.is_empty() {
        return std::cmp::Ordering::Greater;
    }
    if inc.is_empty() {
        // No incoming timestamp is no evidence of a newer revision.
        return std::cmp::Ordering::Less;
    }
    let parse_ts = |s: &str| {
        chrono::DateTime::parse_from_rfc3339(s)
            .or_else(|_| chrono::DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f%z"))
            .or_else(|_| chrono::DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%z"))
            .ok()
    };
    if let (Some(a), Some(b)) = (parse_ts(inc), parse_ts(ex)) {
        a.cmp(&b)
    } else {
        inc.cmp(ex)
    }
}

pub(super) fn upsert_issue_row(
    conn: &Connection,
    site_id: &str,
    issue: &IssueSummary,
    board_id: Option<i64>,
    sprint_id: Option<i64>,
) -> Result<bool> {
    if let Some(existing_updated) = conn
        .prepare_cached("SELECT updated_at FROM issues WHERE site_id = ?1 AND key = ?2")?
        .query_row(params![site_id, &issue.key], |row| row.get::<_, String>(0))
        .optional()?
    {
        if compare_updated_at(&issue.updated_at, &existing_updated) == std::cmp::Ordering::Less {
            if let Some(bid) = board_id {
                conn.prepare_cached(
                    "UPDATE issues SET board_id = COALESCE(board_id, ?1), sprint_id = COALESCE(sprint_id, ?2) WHERE site_id = ?3 AND key = ?4",
                )?
                .execute(params![bid, sprint_id, site_id, &issue.key])?;
            }
            return Ok(false);
        }
    }

    let status_json = serde_json::to_string(&issue.status)?;
    let priority_json = issue
        .priority
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let issue_type_json = serde_json::to_string(&issue.issue_type)?;
    let assignee_json = issue
        .assignee
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let reporter_json = issue
        .reporter
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let labels_json = serde_json::to_string(&issue.labels)?;

    const UPSERT_ISSUE_WITH_BOARD_SQL: &str = "
        INSERT INTO issues (
            site_id, key, id, project_key, board_id, sprint_id, summary,
            status_json, priority_json, issue_type_json, assignee_json, reporter_json,
            parent_key, parent_summary, labels_json, story_points, sprint_name,
            comment_count, attachment_count, created_at, updated_at, web_url
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7,
            ?8, ?9, ?10, ?11, ?12,
            ?13, ?14, ?15, ?16, ?17,
            ?18, ?19, ?20, ?21, ?22
        )
        ON CONFLICT(site_id, key) DO UPDATE SET
            id = excluded.id,
            project_key = excluded.project_key,
            board_id = COALESCE(excluded.board_id, issues.board_id),
            sprint_id = excluded.sprint_id,
            sprint_name = excluded.sprint_name,
            summary = excluded.summary,
            status_json = excluded.status_json,
            priority_json = excluded.priority_json,
            issue_type_json = excluded.issue_type_json,
            assignee_json = excluded.assignee_json,
            reporter_json = excluded.reporter_json,
            parent_key = excluded.parent_key,
            parent_summary = excluded.parent_summary,
            labels_json = excluded.labels_json,
            story_points = excluded.story_points,
            comment_count = excluded.comment_count,
            attachment_count = excluded.attachment_count,
            created_at = excluded.created_at,
            updated_at = CASE
                WHEN TRIM(excluded.updated_at) = '' THEN issues.updated_at
                ELSE excluded.updated_at
            END,
            web_url = excluded.web_url
    ";
    const UPSERT_ISSUE_NO_BOARD_SQL: &str = "
        INSERT INTO issues (
            site_id, key, id, project_key, board_id, sprint_id, summary,
            status_json, priority_json, issue_type_json, assignee_json, reporter_json,
            parent_key, parent_summary, labels_json, story_points, sprint_name,
            comment_count, attachment_count, created_at, updated_at, web_url
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7,
            ?8, ?9, ?10, ?11, ?12,
            ?13, ?14, ?15, ?16, ?17,
            ?18, ?19, ?20, ?21, ?22
        )
        ON CONFLICT(site_id, key) DO UPDATE SET
            id = excluded.id,
            project_key = excluded.project_key,
            board_id = COALESCE(excluded.board_id, issues.board_id),
            sprint_id = COALESCE(excluded.sprint_id, issues.sprint_id),
            sprint_name = COALESCE(excluded.sprint_name, issues.sprint_name),
            summary = excluded.summary,
            status_json = excluded.status_json,
            priority_json = excluded.priority_json,
            issue_type_json = excluded.issue_type_json,
            assignee_json = excluded.assignee_json,
            reporter_json = excluded.reporter_json,
            parent_key = excluded.parent_key,
            parent_summary = excluded.parent_summary,
            labels_json = excluded.labels_json,
            story_points = excluded.story_points,
            comment_count = excluded.comment_count,
            attachment_count = excluded.attachment_count,
            created_at = excluded.created_at,
            updated_at = CASE
                WHEN TRIM(excluded.updated_at) = '' THEN issues.updated_at
                ELSE excluded.updated_at
            END,
            web_url = excluded.web_url
    ";
    let sql = if board_id.is_some() {
        UPSERT_ISSUE_WITH_BOARD_SQL
    } else {
        UPSERT_ISSUE_NO_BOARD_SQL
    };
    conn.prepare_cached(sql)?.execute(params![
        site_id,
        issue.key,
        issue.id,
        issue.project_key,
        board_id,
        sprint_id,
        issue.summary,
        status_json,
        priority_json,
        issue_type_json,
        assignee_json,
        reporter_json,
        issue.parent_key,
        issue.parent_summary,
        labels_json,
        issue.story_points,
        issue.sprint_name,
        issue.comment_count as i64,
        issue.attachment_count as i64,
        issue.created_at,
        issue.updated_at,
        issue.web_url,
    ])?;
    Ok(true)
}

pub(super) fn refresh_issue_fts(
    conn: &Connection,
    site_id: &str,
    key: &str,
    project_key: &str,
    summary: &str,
    description_text: &str,
    labels_text: &str,
) -> Result<()> {
    let Some(rowid): Option<i64> = conn
        .prepare_cached("SELECT rowid FROM issues WHERE site_id = ?1 AND key = ?2")?
        .query_row(params![site_id, key], |r| r.get(0))
        .optional()?
    else {
        return Ok(());
    };
    if let Some((cur_proj, cur_summary, cur_desc, cur_labels)) = conn
        .prepare_cached(
            "SELECT project_key, summary, description_text, labels_text FROM issues_fts WHERE rowid = ?1",
        )?
        .query_row([rowid], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .optional()?
    {
        if cur_proj == project_key
            && cur_summary == summary
            && cur_desc == description_text
            && cur_labels == labels_text
        {
            return Ok(());
        }
        conn.prepare_cached("DELETE FROM issues_fts WHERE rowid = ?1")?
            .execute([rowid])?;
    }
    conn.prepare_cached(
        "
        INSERT INTO issues_fts (rowid, site_id, issue_key, project_key, summary, description_text, labels_text)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
        ",
    )?
    .execute(params![
        rowid,
        site_id,
        key,
        project_key,
        summary,
        description_text,
        labels_text,
    ])?;
    Ok(())
}

pub(super) fn map_issue_summary_row(
    row: &Row<'_>,
    offset: usize,
) -> rusqlite::Result<IssueSummary> {
    let status_json: String = row.get(offset + 4)?;
    let priority_json: Option<String> = row.get(offset + 5)?;
    let issue_type_json: String = row.get(offset + 6)?;
    let assignee_json: Option<String> = row.get(offset + 7)?;
    let reporter_json: Option<String> = row.get(offset + 8)?;
    let labels_json: String = row.get(offset + 11)?;

    let status: IssueStatus = serde_json::from_str(&status_json).unwrap_or_default();
    let priority: Option<IssuePriority> = priority_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    let issue_type: IssueType = serde_json::from_str(&issue_type_json).unwrap_or_default();
    let assignee: Option<UserSummary> = assignee_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    let reporter: Option<UserSummary> = reporter_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    let labels: Vec<String> = serde_json::from_str(&labels_json).unwrap_or_default();

    Ok(IssueSummary {
        id: row.get(offset)?,
        key: row.get(offset + 1)?,
        project_key: row.get(offset + 2)?,
        summary: row.get(offset + 3)?,
        status,
        priority,
        issue_type,
        assignee,
        reporter,
        parent_key: row.get(offset + 9)?,
        parent_summary: row.get(offset + 10)?,
        labels,
        story_points: row.get(offset + 12)?,
        sprint_id: row.get(offset + 13)?,
        sprint_name: row.get(offset + 14)?,
        comment_count: row.get::<_, i64>(offset + 15)?.max(0) as usize,
        attachment_count: row.get::<_, i64>(offset + 16)?.max(0) as usize,
        created_at: row.get(offset + 17)?,
        updated_at: row.get(offset + 18)?,
        web_url: row.get(offset + 19)?,
    })
}
