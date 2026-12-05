//! Jira CLI subcommand dispatcher and handlers.

mod agile;
mod read;
mod workflow;
mod write;

use anyhow::Result;
use bitefoundry_runtime::cli::{read_required_text_input, read_text_input};

use crate::{atlassian::AtlassianClient, config::AppConfig, storage::Storage};

use super::args::JiraSubcommand;
use agile::{cmd_board, cmd_boards, cmd_projects, cmd_sprints};
use read::{
    cmd_issue_open, cmd_issue_search, cmd_issue_view, cmd_issues, IssueSearchArgs, IssueViewArgs,
    IssuesListArgs,
};
use workflow::dispatch_jira_workflow;
use write::{
    cmd_issue_assign, cmd_issue_attach, cmd_issue_comment, cmd_issue_create, cmd_issue_delete,
    cmd_issue_download, cmd_issue_edit, cmd_issue_transition, IssueCreateArgs, IssueEditArgs,
};

#[allow(unused_imports)]
pub(super) use read::{offline_issue_filter, OFFLINE_JQL_ERROR, OFFLINE_MINE_ERROR};

pub(super) async fn dispatch_jira_subcommand(
    cfg: &AppConfig,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
    command: JiraSubcommand,
) -> Result<()> {
    match command {
        JiraSubcommand::Projects {
            refresh,
            limit,
            cursor,
            json,
        } => Box::pin(cmd_projects(cfg, refresh, limit, cursor.as_deref(), json)).await,
        JiraSubcommand::Boards {
            project,
            refresh,
            limit,
            cursor,
            json,
        } => {
            Box::pin(cmd_boards(
                cfg,
                project.as_deref(),
                refresh,
                limit,
                cursor.as_deref(),
                json,
            ))
            .await
        }
        JiraSubcommand::Sprints {
            board_id,
            limit,
            cursor,
            json,
        } => Box::pin(cmd_sprints(cfg, board_id, limit, cursor.as_deref(), json)).await,
        JiraSubcommand::Board {
            board_id,
            sprint,
            json,
        } => Box::pin(cmd_board(cfg, board_id, sprint, json)).await,
        JiraSubcommand::Issues { .. }
        | JiraSubcommand::View { .. }
        | JiraSubcommand::Search { .. }
        | JiraSubcommand::Open { .. } => {
            Box::pin(dispatch_jira_read(
                cfg,
                theme_override,
                no_nerd_fonts,
                command,
            ))
            .await
        }
        JiraSubcommand::Workflow(command) => Box::pin(dispatch_jira_workflow(cfg, command)).await,
        other => Box::pin(dispatch_jira_write(cfg, other)).await,
    }
}

async fn dispatch_jira_read(
    cfg: &AppConfig,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
    command: JiraSubcommand,
) -> Result<()> {
    match command {
        JiraSubcommand::Issues {
            project,
            jql,
            mine,
            status,
            limit,
            page_token,
            start_at,
            offline,
            json,
        } => {
            Box::pin(cmd_issues(
                cfg,
                IssuesListArgs {
                    project: project.as_deref(),
                    jql: jql.as_deref(),
                    mine,
                    status: status.as_deref(),
                    limit,
                    page_token: page_token.as_deref(),
                    start_at,
                    offline,
                    json_out: json,
                },
            ))
            .await
        }
        JiraSubcommand::View {
            key,
            preview_images,
            offline,
            print,
            pager,
            json,
            compact: _,
            full,
            fields,
        } => {
            Box::pin(cmd_issue_view(
                cfg,
                IssueViewArgs {
                    key: &key,
                    preview_images,
                    offline,
                    print_ansi: print,
                    use_pager: pager,
                    theme_override,
                    no_nerd_fonts,
                    json_out: json,
                    compact: !full,
                    fields: &fields,
                },
            ))
            .await
        }
        JiraSubcommand::Search {
            query,
            jql,
            remote,
            limit,
            page_token,
            start_at,
            json,
        } => {
            Box::pin(cmd_issue_search(
                cfg,
                IssueSearchArgs {
                    query: &query,
                    jql,
                    remote,
                    limit,
                    page_token: page_token.as_deref(),
                    start_at,
                    json_out: json,
                },
            ))
            .await
        }
        JiraSubcommand::Open { key } => Box::pin(cmd_issue_open(cfg, &key)).await,
        _ => unreachable!(),
    }
}

async fn dispatch_jira_write(cfg: &AppConfig, command: JiraSubcommand) -> Result<()> {
    match command {
        JiraSubcommand::Create {
            summary_pos,
            project,
            issue_type,
            summary,
            body,
            body_file,
            priority,
            assignee,
            label,
            parent,
            json,
            full,
        } => {
            let resolved_summary = summary.or(summary_pos).unwrap_or_default();
            Box::pin(cmd_issue_create(
                cfg,
                IssueCreateArgs {
                    project: project.as_deref(),
                    issue_type: &issue_type,
                    summary: &resolved_summary,
                    body: body.as_deref(),
                    body_file: body_file.as_deref(),
                    priority: priority.as_deref(),
                    assignee: assignee.as_deref(),
                    labels: label,
                    parent: parent.as_deref(),
                    json_out: json,
                    full,
                },
            ))
            .await
        }
        JiraSubcommand::Edit {
            key,
            summary,
            body,
            priority,
            assignee,
            label,
            json,
            full,
        } => {
            Box::pin(cmd_issue_edit(
                cfg,
                IssueEditArgs {
                    key: &key,
                    summary,
                    body,
                    priority,
                    assignee,
                    labels: label,
                    json_out: json,
                    full,
                },
            ))
            .await
        }
        JiraSubcommand::Transition {
            key,
            status,
            comment,
            comment_file,
            list,
            json,
        } => {
            let comment = read_text_input(comment.as_deref(), comment_file.as_deref())?;
            Box::pin(cmd_issue_transition(
                cfg,
                &key,
                status.as_deref(),
                comment.as_deref(),
                list,
                json,
            ))
            .await
        }
        JiraSubcommand::Assign {
            key,
            assignee_pos,
            to,
            unassign,
            json,
        } => {
            let resolved_to = to.or(assignee_pos);
            Box::pin(cmd_issue_assign(
                cfg,
                &key,
                resolved_to.as_deref(),
                unassign,
                json,
            ))
            .await
        }
        JiraSubcommand::Comment {
            key,
            body,
            body_file,
            json,
        } => {
            let body = read_required_text_input(body.as_deref(), body_file.as_deref(), "comment")?;
            Box::pin(cmd_issue_comment(cfg, &key, &body, json)).await
        }
        JiraSubcommand::Attach { key, file, json } => {
            Box::pin(cmd_issue_attach(cfg, &key, &file, json)).await
        }
        JiraSubcommand::Download {
            key,
            attachment_id,
            dir,
            json,
        } => {
            Box::pin(cmd_issue_download(
                cfg,
                &key,
                attachment_id.as_deref(),
                dir.as_deref(),
                json,
            ))
            .await
        }
        JiraSubcommand::Delete { key, yes, json } => {
            Box::pin(cmd_issue_delete(cfg, &key, yes, json)).await
        }
        _ => unreachable!(),
    }
}

async fn refresh_cli_issue_cache(client: &AtlassianClient, storage: &Storage, key: &str) {
    let site_id = client.site_id();
    if let Ok((mut detail, meta)) = client.get_issue_with_meta(key).await {
        let _ = storage.upsert_issue_detail_for_site_merging(
            site_id,
            &mut detail,
            !meta.remote_links_ok,
        );
    }
}
