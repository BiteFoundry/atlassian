//! Jira projects, Agile boards, sprints, and Kanban board CLI handlers.

use anyhow::{Context, Result};
use serde_json::json;

use crate::{
    config::AppConfig,
    models::{parse_offset_cursor, slice_page, BoardSummary},
    safe_text::sanitize_terminal_inline,
    serve, sync,
};

use super::super::{format::format_kanban_board, runtime::open_runtime};

pub(super) async fn cmd_projects(
    cfg: &AppConfig,
    refresh: bool,
    limit: Option<usize>,
    cursor: Option<&str>,
    json_out: bool,
) -> Result<()> {
    let offset = parse_offset_cursor(cursor).map_err(anyhow::Error::msg)?;
    let eff_limit = limit
        .map(serve::clamp_limit)
        .unwrap_or(if json_out { 50 } else { usize::MAX });
    let (auth, client, storage) = open_runtime(cfg, refresh)?;
    let site_id = client.site_id();
    let cached = storage.list_projects_for_site(site_id)?;
    let all = if refresh || cached.is_empty() {
        if !refresh && !auth.is_logged_in() {
            cached
        } else {
            let fetched = client.list_projects().await?;
            let _ = storage.upsert_projects_for_site(site_id, &fetched);
            let stored = storage.list_projects_for_site(site_id)?;
            if stored.is_empty() {
                fetched
            } else {
                stored
            }
        }
    } else {
        cached
    };
    let page = slice_page(all, offset, eff_limit);

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "projects": page.items,
                "returned": page.items.len(),
                "has_more": page.has_more,
                "next_cursor": page.next_cursor,
            }))?
        );
    } else if page.items.is_empty() {
        println!("No projects found.");
    } else {
        for p in &page.items {
            println!(
                "{:<10} {:<28} [{}] lead={}",
                sanitize_terminal_inline(&p.key),
                sanitize_terminal_inline(&p.name),
                sanitize_terminal_inline(&p.project_type),
                sanitize_terminal_inline(p.lead_name.as_deref().unwrap_or("-"))
            );
        }
        if let Some(next) = page.next_cursor.as_deref() {
            eprintln!("Next page: --cursor {next}");
        }
    }
    Ok(())
}

pub(super) async fn cmd_boards(
    cfg: &AppConfig,
    project: Option<&str>,
    refresh: bool,
    limit: Option<usize>,
    cursor: Option<&str>,
    json_out: bool,
) -> Result<()> {
    let offset = parse_offset_cursor(cursor).map_err(anyhow::Error::msg)?;
    let eff_limit = limit
        .map(serve::clamp_limit)
        .unwrap_or(if json_out { 50 } else { usize::MAX });
    let (auth, client, storage) = open_runtime(cfg, refresh)?;
    let site_id = client.site_id();
    let cached = storage.list_boards_for_site(site_id, project)?;
    let all = if refresh || cached.is_empty() {
        if !refresh && !auth.is_logged_in() {
            cached
        } else {
            let fetched = client.list_boards(project).await?;
            let _ = storage.upsert_boards_for_site(site_id, &fetched);
            let stored = storage.list_boards_for_site(site_id, project)?;
            if stored.is_empty() {
                fetched
            } else {
                stored
            }
        }
    } else {
        cached
    };
    let page = slice_page(all, offset, eff_limit);

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "boards": page.items,
                "returned": page.items.len(),
                "has_more": page.has_more,
                "next_cursor": page.next_cursor,
            }))?
        );
    } else if page.items.is_empty() {
        println!("No boards found.");
    } else {
        for b in &page.items {
            println!(
                "#{:<6} {:<32} ({}) project={}",
                b.id,
                sanitize_terminal_inline(&b.name),
                sanitize_terminal_inline(&b.board_type),
                sanitize_terminal_inline(b.project_key.as_deref().unwrap_or("-"))
            );
        }
        if let Some(next) = page.next_cursor.as_deref() {
            eprintln!("Next page: --cursor {next}");
        }
    }
    Ok(())
}

pub(super) async fn cmd_sprints(
    cfg: &AppConfig,
    board_id: i64,
    limit: usize,
    cursor: Option<&str>,
    json_out: bool,
) -> Result<()> {
    let start = parse_offset_cursor(cursor).map_err(anyhow::Error::msg)?;
    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let site_id = client.site_id();
    let page = client
        .list_board_sprints_page(board_id, serve::clamp_limit(limit), start)
        .await?;
    let _ = storage.upsert_sprints_for_site(site_id, &page.items);

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "board_id": board_id,
                "sprints": page.items,
                "returned": page.items.len(),
                "has_more": page.has_more,
                "next_cursor": page.next_cursor,
            }))?
        );
    } else if page.items.is_empty() {
        println!("No sprints found for board #{board_id}.");
    } else {
        for s in &page.items {
            println!(
                "#{:<6} [{}] {:<28} {} ~ {}",
                s.id,
                sanitize_terminal_inline(&s.state),
                sanitize_terminal_inline(&s.name),
                sanitize_terminal_inline(s.start_date.as_deref().unwrap_or("-")),
                sanitize_terminal_inline(s.end_date.as_deref().unwrap_or("-"))
            );
        }
        if let Some(next) = page.next_cursor.as_deref() {
            eprintln!("Next page: --cursor {next}");
        }
    }
    Ok(())
}

pub(super) async fn cmd_board(
    cfg: &AppConfig,
    board_id: Option<i64>,
    sprint_id: Option<i64>,
    json_out: bool,
) -> Result<()> {
    let (_auth, client, storage) = open_runtime(cfg, true)?;
    let site_id = client.site_id();

    let mut boards = storage.list_boards_for_site(site_id, cfg.default_project.as_deref())?;
    if boards.is_empty() {
        boards = client.list_boards(cfg.default_project.as_deref()).await?;
        let _ = storage.upsert_boards_for_site(site_id, &boards);
    }

    let mut board = match board_id.or(cfg.default_board_id) {
        Some(id) => boards
            .into_iter()
            .find(|b| b.id == id)
            .unwrap_or_else(|| BoardSummary {
                id,
                name: format!("Board #{id}"),
                board_type: "kanban".to_string(),
                ..Default::default()
            }),
        None => boards
            .into_iter()
            .next()
            .context("No available Jira boards found. Specify `board <ID>`.")?,
    };

    let need_cols = board.columns.is_empty();
    let (cols_opt, sprints, issues) = if let Some(sid) = sprint_id {
        let (cols_res, sprints_res, issues_res) = tokio::join!(
            async {
                if need_cols {
                    client.get_board_columns(board.id).await.ok()
                } else {
                    None
                }
            },
            client.list_board_sprints(board.id),
            sync::load_board_issues_for_site(&client, &storage, site_id, board.id, Some(sid)),
        );
        let sprints = sprints_res.unwrap_or_default();
        let _ = storage.upsert_sprints_for_site(site_id, &sprints);
        (cols_res, sprints, issues_res?)
    } else {
        let (cols_res, sprints_res) = tokio::join!(
            async {
                if need_cols {
                    client.get_board_columns(board.id).await.ok()
                } else {
                    None
                }
            },
            client.list_board_sprints(board.id),
        );
        let sprints = sprints_res.unwrap_or_default();
        let _ = storage.upsert_sprints_for_site(site_id, &sprints);
        let active_id = sprints
            .iter()
            .find(|s| s.state.eq_ignore_ascii_case("active"))
            .map(|s| s.id);
        let issues =
            sync::load_board_issues_for_site(&client, &storage, site_id, board.id, active_id)
                .await?;
        (cols_res, sprints, issues)
    };
    if let Some(cols) = cols_opt {
        board.columns = cols;
    }

    let active_sprint = if let Some(sid) = sprint_id {
        sprints.iter().find(|s| s.id == sid).cloned()
    } else {
        sprints
            .iter()
            .find(|s| s.state.eq_ignore_ascii_case("active"))
            .cloned()
    };

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "board": board,
                "sprint": active_sprint,
                "issues": issues,
            }))?
        );
    } else {
        print!(
            "{}",
            format_kanban_board(&board, active_sprint.as_ref(), &issues)
        );
    }
    Ok(())
}
