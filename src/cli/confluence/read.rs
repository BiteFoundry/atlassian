//! Read-only Confluence CLI handlers (`spaces`, `pages`, `view`, `search`, `open`).

use anyhow::{bail, Context, Result};
use serde_json::json;

use crate::{
    atlassian::client::is_not_found_error,
    config::AppConfig,
    models::{parse_offset_cursor, slice_page},
    safe_text::sanitize_terminal_inline,
    serve,
};

use super::super::{
    format::{print_page_detail, print_page_detail_ansi, render_attachments_preview},
    runtime::open_runtime,
};

pub(super) struct PageViewArgs<'a> {
    pub(super) page_id: &'a str,
    pub(super) preview_images: bool,
    pub(super) offline: bool,
    pub(super) print_ansi: bool,
    pub(super) use_pager: bool,
    pub(super) theme_override: Option<&'a str>,
    pub(super) no_nerd_fonts: bool,
    pub(super) json_out: bool,
    pub(super) compact: bool,
}

pub(super) async fn cmd_spaces(
    cfg: &AppConfig,
    refresh: bool,
    limit: usize,
    cursor: Option<&str>,
    json_out: bool,
) -> Result<()> {
    let offset = parse_offset_cursor(cursor).map_err(anyhow::Error::msg)?;
    let limit = serve::clamp_limit(limit);
    let (auth, client, storage) = open_runtime(cfg, refresh)?;
    let site_id = client.site_id();
    let cached = storage.list_spaces_for_site(site_id)?;
    let all = if refresh || cached.is_empty() {
        if !refresh && !auth.is_logged_in() {
            cached
        } else {
            let fetched = client.list_all_spaces().await?;
            let _ = storage.upsert_spaces_for_site(site_id, &fetched);
            let stored = storage.list_spaces_for_site(site_id)?;
            if stored.is_empty() {
                fetched
            } else {
                stored
            }
        }
    } else {
        cached
    };
    let page = slice_page(all, offset, limit);

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "spaces": page.items,
                "returned": page.items.len(),
                "has_more": page.has_more,
                "next_cursor": page.next_cursor,
            }))?
        );
    } else if page.items.is_empty() {
        println!("No spaces found.");
    } else {
        for s in &page.items {
            println!(
                "{:<12} {:<32} [{}]",
                sanitize_terminal_inline(&s.key),
                sanitize_terminal_inline(&s.name),
                sanitize_terminal_inline(&s.space_type)
            );
        }
        if let Some(next) = page.next_cursor.as_deref() {
            eprintln!("Next page: --cursor {next}");
        }
    }
    Ok(())
}

pub(super) async fn cmd_pages(
    cfg: &AppConfig,
    space: Option<&str>,
    parent: Option<&str>,
    limit: usize,
    cursor: Option<&str>,
    offline: bool,
    json_out: bool,
) -> Result<()> {
    let clean_cursor = cursor.map(str::trim).filter(|s| !s.is_empty());
    let first_page = clean_cursor.is_none();
    let offline_offset = if offline {
        parse_offset_cursor(clean_cursor).map_err(anyhow::Error::msg)?
    } else {
        0
    };
    let limit = serve::clamp_limit(limit);
    let (_auth, client, storage) = open_runtime(cfg, !offline)?;
    let site_id = client.site_id();

    let page = if let Some(parent_id) = parent {
        if offline {
            let rows = storage.list_child_pages_for_site(site_id, parent_id)?;
            slice_page(rows, offline_offset, limit)
        } else {
            let mut fetched = client
                .list_child_pages_page(parent_id, limit, clean_cursor)
                .await?;
            let _ =
                storage.record_child_pages_page_for_site(site_id, parent_id, &fetched, first_page);
            let _ = storage.overlay_children_state_for_site(site_id, &mut fetched.items);
            fetched
        }
    } else if let Some(sp) = space.or(cfg.default_space_key.as_deref()) {
        if offline {
            let rows = storage.list_space_root_pages_for_site(site_id, sp)?;
            slice_page(rows, offline_offset, limit)
        } else {
            let mut fetched = client
                .list_space_root_pages_page(sp, limit, clean_cursor)
                .await?;
            let _ = storage.record_root_pages_page_for_site(site_id, sp, &fetched, first_page);
            let _ = storage.overlay_children_state_for_site(site_id, &mut fetched.items);
            fetched
        }
    } else if offline {
        let rows = storage.list_recent_pages_for_site(
            site_id,
            offline_offset.saturating_add(limit).saturating_add(1),
        )?;
        slice_page(rows, offline_offset, limit)
    } else {
        bail!("Specify a space key or `--parent <PAGE_ID>`.");
    };

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "pages": page.items,
                "returned": page.items.len(),
                "has_more": page.has_more,
                "next_cursor": page.next_cursor,
            }))?
        );
    } else if page.items.is_empty() {
        println!("No pages found.");
    } else {
        for p in &page.items {
            let children_mark = if p.has_children == Some(true) {
                "▸"
            } else {
                "·"
            };
            println!(
                "{children_mark} {:<12} [{}] v{} {}",
                sanitize_terminal_inline(&p.id),
                sanitize_terminal_inline(&p.space_key),
                p.version_number,
                sanitize_terminal_inline(&p.title)
            );
        }
        if let Some(next) = page.next_cursor.as_deref() {
            eprintln!("Next page: --cursor {next}");
        }
    }
    Ok(())
}

pub(super) async fn cmd_page_view(cfg: &AppConfig, args: PageViewArgs<'_>) -> Result<()> {
    let PageViewArgs {
        page_id,
        preview_images,
        offline,
        print_ansi,
        use_pager,
        theme_override,
        no_nerd_fonts,
        json_out,
        compact,
    } = args;
    let (_auth, client, storage) = open_runtime(cfg, !offline)?;
    let site_id = client.site_id();
    let (detail, detail_stale) = if offline {
        let d = storage
            .get_page_detail_for_site(site_id, page_id)?
            .with_context(|| format!("Page '{page_id}' not found in offline cache."))?;
        let stale = storage
            .is_page_detail_stale_for_site(site_id, page_id)
            .unwrap_or(false);
        (d, stale)
    } else {
        let (mut fetched, meta) = match client
            .get_page_with_meta_in_cache(page_id, site_id, &storage)
            .await
        {
            Ok(res) => res,
            Err(err) => {
                if is_not_found_error(&err) {
                    let _ = storage.delete_page_for_site(site_id, page_id);
                }
                return Err(err);
            }
        };
        let _ = storage.upsert_page_detail_for_site_with_meta(site_id, &mut fetched, meta);
        (fetched, false)
    };

    if json_out {
        let body = if compact {
            let mut hint = format!("atlassian wiki view {page_id} --json --full");
            if offline {
                hint.push_str(" --offline");
            }
            detail.compact_output(&hint)
        } else {
            detail.output(false)
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "site_id": site_id,
                "detail_stale": detail_stale,
                "page": body,
            }))?
        );
        return Ok(());
    }

    if print_ansi || use_pager {
        print_page_detail_ansi(
            cfg,
            &detail,
            detail_stale,
            theme_override,
            no_nerd_fonts,
            use_pager,
        )?;
    } else {
        print_page_detail(&detail);
        if detail_stale {
            println!(
                "\n[Note] Cached page body is from an earlier version. Fetch online to refresh."
            );
        }
    }

    if preview_images && !offline {
        render_attachments_preview(&client, &detail.attachments, None, None).await;
    }
    Ok(())
}

pub(super) async fn cmd_page_search(
    cfg: &AppConfig,
    query: &str,
    cql: bool,
    remote: bool,
    limit: usize,
    json_out: bool,
) -> Result<()> {
    let limit = serve::clamp_limit(limit);
    let use_remote = remote || cql;
    let (_auth, client, storage) = open_runtime(cfg, use_remote)?;
    let site_id = client.site_id();

    if use_remote {
        let effective_cql = if cql || serve::looks_like_cql_expr(query) {
            query.to_string()
        } else {
            format!("text ~ \"{}\"", serve::escape_jql_str(query))
        };
        let pages = client.search_confluence_cql(&effective_cql, limit).await?;
        let _ = storage.upsert_pages_for_site(site_id, &pages);

        if json_out {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "remote": true,
                    "site_id": site_id,
                    "cql": effective_cql,
                    "pages": pages,
                }))?
            );
        } else if pages.is_empty() {
            println!("No results found.");
        } else {
            for p in &pages {
                println!(
                    "{:<12} [{}] {}",
                    sanitize_terminal_inline(&p.id),
                    sanitize_terminal_inline(&p.space_key),
                    sanitize_terminal_inline(&p.title)
                );
            }
        }
    } else {
        let scope_site = if cfg.active_site.is_some() || cfg.effective_sites().len() <= 1 {
            Some(site_id)
        } else {
            None
        };
        let hits: Vec<_> = storage
            .search_pages_scoped(query, scope_site, limit)?
            .into_iter()
            .map(|(_, h)| h)
            .collect();
        if json_out {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "remote": false,
                    "query": query,
                    "hits": hits,
                }))?
            );
        } else if hits.is_empty() {
            println!("No results in local cache. (Use `--remote` to search Confluence server)");
        } else {
            for h in &hits {
                println!(
                    "{:<12} [{} · {}] {} — {}",
                    sanitize_terminal_inline(&h.id_or_key),
                    sanitize_terminal_inline(&h.container),
                    sanitize_terminal_inline(&h.status_or_version),
                    sanitize_terminal_inline(&h.title),
                    sanitize_terminal_inline(&h.snippet)
                );
            }
        }
    }
    Ok(())
}

pub(super) async fn cmd_page_open(cfg: &AppConfig, page_id: &str) -> Result<()> {
    let (auth, client, storage) = open_runtime(cfg, false)?;
    let site_id = client.site_id();
    let url = if let Ok(Some(detail)) = storage.get_page_detail_for_site(site_id, page_id) {
        detail.summary.web_url
    } else if auth.is_logged_in() {
        client.get_page(page_id).await?.summary.web_url
    } else {
        let root = cfg.effective_confluence_root();
        if root.is_empty() {
            bail!("Cannot build web URL. Run `confluence login` first.");
        }
        format!("{root}/pages/{page_id}")
    };
    open::that(&url).with_context(|| format!("Failed to open browser: {url}"))?;
    println!("Opened in browser: {url}");
    Ok(())
}
