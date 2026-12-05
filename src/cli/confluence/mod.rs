//! Confluence CLI subcommand dispatcher and handlers.

mod read;
mod write;

use anyhow::Result;
use bitefoundry_runtime::cli::read_required_text_input;

use crate::{atlassian::AtlassianClient, config::AppConfig, storage::Storage};

use super::args::WikiCommand;
use read::{cmd_page_open, cmd_page_search, cmd_page_view, cmd_pages, cmd_spaces, PageViewArgs};
use write::{
    cmd_page_attach, cmd_page_comment, cmd_page_create, cmd_page_delete, cmd_page_download,
    cmd_page_edit, dispatch_confluence_workflow, PageCreateArgs, PageEditArgs,
};

pub(super) async fn dispatch_wiki_subcommand(
    cfg: &AppConfig,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
    command: WikiCommand,
) -> Result<()> {
    match command {
        WikiCommand::Spaces {
            refresh,
            limit,
            cursor,
            json,
        } => Box::pin(cmd_spaces(cfg, refresh, limit, cursor.as_deref(), json)).await,
        WikiCommand::Pages {
            space,
            parent,
            limit,
            cursor,
            offline,
            json,
        } => {
            Box::pin(cmd_pages(
                cfg,
                space.as_deref(),
                parent.as_deref(),
                limit,
                cursor.as_deref(),
                offline,
                json,
            ))
            .await
        }
        WikiCommand::Workflow(command) => {
            Box::pin(dispatch_confluence_workflow(cfg, command)).await
        }
        WikiCommand::View {
            page_id,
            preview_images,
            offline,
            print,
            pager,
            json,
            compact: _,
            full,
        } => {
            Box::pin(cmd_page_view(
                cfg,
                PageViewArgs {
                    page_id: &page_id,
                    preview_images,
                    offline,
                    print_ansi: print,
                    use_pager: pager,
                    theme_override,
                    no_nerd_fonts,
                    json_out: json,
                    compact: !full,
                },
            ))
            .await
        }
        WikiCommand::Create {
            title_pos,
            space,
            parent,
            title,
            body,
            body_file,
            json,
            full,
        } => {
            let resolved_title = title.or(title_pos).unwrap_or_default();
            Box::pin(cmd_page_create(
                cfg,
                PageCreateArgs {
                    space: space.as_deref(),
                    parent: parent.as_deref(),
                    title: &resolved_title,
                    body: body.as_deref(),
                    body_file: body_file.as_deref(),
                    json_out: json,
                    full,
                },
            ))
            .await
        }
        WikiCommand::Edit {
            page_id,
            title,
            body,
            prev_version,
            message,
            json,
            full,
        } => {
            Box::pin(cmd_page_edit(
                cfg,
                PageEditArgs {
                    page_id: &page_id,
                    title,
                    body,
                    prev_version,
                    message,
                    json_out: json,
                    full,
                },
            ))
            .await
        }
        WikiCommand::Comment {
            page_id,
            body,
            body_file,
            json,
        } => {
            let body = read_required_text_input(body.as_deref(), body_file.as_deref(), "comment")?;
            Box::pin(cmd_page_comment(cfg, &page_id, &body, json)).await
        }
        WikiCommand::Attach {
            page_id,
            file,
            json,
        } => Box::pin(cmd_page_attach(cfg, &page_id, &file, json)).await,
        WikiCommand::Download {
            page_id,
            attachment_id,
            dir,
            json,
        } => {
            Box::pin(cmd_page_download(
                cfg,
                &page_id,
                attachment_id.as_deref(),
                dir.as_deref(),
                json,
            ))
            .await
        }
        WikiCommand::Delete { page_id, yes, json } => {
            Box::pin(cmd_page_delete(cfg, &page_id, yes, json)).await
        }
        WikiCommand::Search {
            query,
            cql,
            remote,
            limit,
            json,
        } => Box::pin(cmd_page_search(cfg, &query, cql, remote, limit, json)).await,
        WikiCommand::Open { page_id } => Box::pin(cmd_page_open(cfg, &page_id)).await,
    }
}

async fn refresh_cli_page_cache(client: &AtlassianClient, storage: &Storage, page_id: &str) {
    let site_id = client.site_id();
    if let Ok((mut detail, meta)) = client
        .get_page_with_meta_in_cache(page_id, site_id, storage)
        .await
    {
        let _ = storage.upsert_page_detail_for_site_with_meta(site_id, &mut detail, meta);
    }
}
