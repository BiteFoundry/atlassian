//! Read-only Jira issue CLI handlers (`issues`, `view`, `search`, `open`).

use anyhow::{bail, Context, Result};
use serde_json::json;

use crate::{
    atlassian::{client::is_not_found_error, AtlassianClient},
    config::AppConfig,
    safe_text::sanitize_terminal_inline,
    serve,
    storage::IssueListFilter,
};

use super::super::{
    format::{print_issue_detail, print_issue_detail_ansi, render_attachments_preview},
    runtime::open_runtime,
};

pub(in crate::cli) const OFFLINE_JQL_ERROR: &str =
    "--jql cannot be evaluated offline; use --project/--status/--mine or \"atlassian search <text>\"";
pub(in crate::cli) const OFFLINE_MINE_ERROR: &str =
    "--mine --offline needs a cached identity; run \"atlassian whoami\" once online";

/// The cache filter for `issues --offline`: project (or the default project), status and, for
/// `--mine`, the signed-in user `whoami` saved. JQL needs a server, so it is refused.
pub(in crate::cli) fn offline_issue_filter<'a>(
    cfg: &'a AppConfig,
    project: Option<&'a str>,
    jql: Option<&str>,
    mine: bool,
    status: Option<&'a str>,
    me: Option<&'a str>,
) -> Result<IssueListFilter<'a>> {
    if jql.is_some_and(|raw| !raw.trim().is_empty()) {
        bail!(OFFLINE_JQL_ERROR);
    }
    let nonempty = |s: &'a str| Some(s.trim()).filter(|s| !s.is_empty());
    let assignee_id = if mine {
        Some(me.and_then(nonempty).context(OFFLINE_MINE_ERROR)?)
    } else {
        None
    };
    Ok(IssueListFilter {
        project: project
            .or(cfg.default_project.as_deref())
            .and_then(nonempty),
        status_contains: status.and_then(nonempty),
        assignee_id,
        open_only: false,
    })
}

pub(super) struct IssuesListArgs<'a> {
    pub(super) project: Option<&'a str>,
    pub(super) jql: Option<&'a str>,
    pub(super) mine: bool,
    pub(super) status: Option<&'a str>,
    pub(super) limit: usize,
    pub(super) page_token: Option<&'a str>,
    pub(super) start_at: Option<usize>,
    pub(super) offline: bool,
    pub(super) json_out: bool,
}

pub(super) struct IssueViewArgs<'a> {
    pub(super) key: &'a str,
    pub(super) preview_images: bool,
    pub(super) offline: bool,
    pub(super) print_ansi: bool,
    pub(super) use_pager: bool,
    pub(super) theme_override: Option<&'a str>,
    pub(super) no_nerd_fonts: bool,
    pub(super) json_out: bool,
    pub(super) compact: bool,
    pub(super) fields: &'a [String],
}

pub(super) struct IssueSearchArgs<'a> {
    pub(super) query: &'a str,
    pub(super) jql: bool,
    pub(super) remote: bool,
    pub(super) limit: usize,
    pub(super) page_token: Option<&'a str>,
    pub(super) start_at: Option<usize>,
    pub(super) json_out: bool,
}

pub(super) async fn cmd_issues(cfg: &AppConfig, args: IssuesListArgs<'_>) -> Result<()> {
    let IssuesListArgs {
        project,
        jql,
        mine,
        status,
        limit,
        page_token,
        start_at,
        offline,
        json_out,
    } = args;
    let (_auth, client, storage) = open_runtime(cfg, !offline)?;
    let site_id = client.site_id();
    let limit = serve::clamp_limit(limit);

    let (issues, remote_page) = if offline {
        let me = if mine {
            client
                .cached_me()
                .or_else(|| storage.identity_for_site(site_id).ok().flatten())
                .map(|user| user.id)
        } else {
            None
        };
        let filter = offline_issue_filter(cfg, project, jql, mine, status, me.as_deref())?;
        (
            storage.list_issues_filtered_for_site(site_id, &filter, limit)?,
            None,
        )
    } else {
        let effective_jql = if let Some(raw) = jql {
            raw.to_string()
        } else {
            let mut clauses = Vec::new();
            if let Some(p) = project.or(cfg.default_project.as_deref()) {
                if !p.trim().is_empty() {
                    clauses.push(format!("project = \"{}\"", serve::escape_jql_str(p.trim())));
                }
            }
            if mine {
                clauses.push("assignee = currentUser()".to_string());
            }
            if let Some(st) = status {
                clauses.push(format!("status = \"{}\"", serve::escape_jql_str(st.trim())));
            }
            if clauses.is_empty() {
                AtlassianClient::my_open_issues_jql().to_string()
            } else {
                format!("{} ORDER BY updated DESC", clauses.join(" AND "))
            }
        };
        let page = client
            .search_issues_jql(&effective_jql, limit, page_token, start_at)
            .await?;
        let _ = storage.upsert_issues_for_site(site_id, &page.issues);
        let issues = page.issues.clone();
        (issues, Some(page))
    };

    if json_out {
        if let Some(page) = remote_page {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "issues": page.issues,
                    "next_page_token": page.next_page_token,
                    "next_start_at": page.next_start_at,
                    "total": page.total,
                }))?
            );
        } else {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({ "issues": issues }))?
            );
        }
    } else if issues.is_empty() {
        println!("No issues found.");
    } else {
        for issue in &issues {
            let assignee = issue
                .assignee
                .as_ref()
                .map(|u| u.display_name.as_str())
                .unwrap_or("Unassigned");
            let prio = issue
                .priority
                .as_ref()
                .map(|p| p.name.as_str())
                .unwrap_or("-");
            println!(
                "{:<12} [{:<12}] ({:<6}) {:<12} {}",
                sanitize_terminal_inline(&issue.key),
                sanitize_terminal_inline(&issue.status.name),
                sanitize_terminal_inline(prio),
                sanitize_terminal_inline(assignee),
                sanitize_terminal_inline(&issue.summary)
            );
        }
        if let Some(page) = remote_page {
            if let Some(tok) = page.next_page_token.as_deref() {
                eprintln!("Next page: --page-token {tok}");
            } else if let Some(next_start) = page.next_start_at {
                eprintln!("Next page: --start-at {next_start}");
            }
        }
    }
    Ok(())
}

pub(super) async fn cmd_issue_view(cfg: &AppConfig, args: IssueViewArgs<'_>) -> Result<()> {
    let IssueViewArgs {
        key,
        preview_images,
        offline,
        print_ansi,
        use_pager,
        theme_override,
        no_nerd_fonts,
        json_out,
        compact,
        fields,
    } = args;
    let (_auth, client, storage) = open_runtime(cfg, !offline)?;
    let site_id = client.site_id();
    let (detail, detail_stale) = if offline {
        let d = storage
            .get_issue_detail_for_site(site_id, key)?
            .with_context(|| format!("Issue '{key}' not found in offline cache."))?;
        let stale = storage
            .is_issue_detail_stale_for_site(site_id, key)
            .unwrap_or(false);
        (d, stale)
    } else {
        let (mut fetched, meta) = match client.get_issue_with_meta(key).await {
            Ok(res) => res,
            Err(err) => {
                if is_not_found_error(&err) {
                    let _ = storage.delete_issue_for_site(site_id, key);
                }
                return Err(err);
            }
        };
        let _ = storage.upsert_issue_detail_for_site_merging(
            site_id,
            &mut fetched,
            !meta.remote_links_ok,
        );
        (fetched, false)
    };

    if json_out {
        let body = if !fields.is_empty() {
            detail.projected_output(fields)
        } else if compact {
            let mut hint = format!("atlassian view {key} --json --fields <field> (or --full)");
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
                "issue": body,
            }))?
        );
        return Ok(());
    }

    if print_ansi || use_pager {
        print_issue_detail_ansi(
            cfg,
            &detail,
            detail_stale,
            theme_override,
            no_nerd_fonts,
            use_pager,
        )?;
    } else {
        print_issue_detail(&detail);
        if detail_stale {
            println!(
                "\n[Note] Cached issue details are from an earlier revision. Fetch online to refresh."
            );
        }
    }

    if preview_images && !offline {
        render_attachments_preview(&client, &detail.attachments, None, None).await;
    }
    Ok(())
}

pub(super) async fn cmd_issue_search(cfg: &AppConfig, args: IssueSearchArgs<'_>) -> Result<()> {
    let IssueSearchArgs {
        query,
        jql,
        remote,
        limit,
        page_token,
        start_at,
        json_out,
    } = args;
    let limit = serve::clamp_limit(limit);
    let use_remote = remote || jql;
    let clean_token = page_token.map(str::trim).filter(|s| !s.is_empty());
    if !use_remote && (clean_token.is_some() || start_at.is_some()) {
        bail!("--page-token and --start-at require --remote or --jql");
    }
    let (_auth, client, storage) = open_runtime(cfg, use_remote)?;
    let site_id = client.site_id();

    if use_remote {
        let effective_jql = if jql || serve::looks_like_jql_expr(query) {
            query.to_string()
        } else {
            format!(
                "text ~ \"{}\" ORDER BY updated DESC",
                serve::escape_jql_str(query)
            )
        };
        let page = client
            .search_issues_jql(&effective_jql, limit, clean_token, start_at)
            .await?;
        let _ = storage.upsert_issues_for_site(site_id, &page.issues);

        if json_out {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "remote": true,
                    "site_id": site_id,
                    "jql": effective_jql,
                    "issues": page.issues,
                    "next_page_token": page.next_page_token,
                    "next_start_at": page.next_start_at,
                    "total": page.total,
                }))?
            );
        } else if page.issues.is_empty() {
            println!("No results found.");
        } else {
            for i in &page.issues {
                println!("{:<12} [{:<12}] {}", i.key, i.status.name, i.summary);
            }
            if let Some(tok) = page.next_page_token.as_deref() {
                eprintln!("Next page: --page-token {tok}");
            } else if let Some(next_start) = page.next_start_at {
                eprintln!("Next page: --start-at {next_start}");
            }
        }
    } else {
        let scope_site = if cfg.active_site.is_some() || cfg.effective_sites().len() <= 1 {
            Some(site_id)
        } else {
            None
        };
        let hits: Vec<_> = storage
            .search_issues_scoped(query, scope_site, limit)?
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
            println!("No results in local cache. (Use `--remote` to search Jira server)");
        } else {
            for h in &hits {
                println!(
                    "{:<12} [{:<12}] {} — {}",
                    h.id_or_key, h.status_or_version, h.title, h.snippet
                );
            }
        }
    }
    Ok(())
}

pub(super) async fn cmd_issue_open(cfg: &AppConfig, key: &str) -> Result<()> {
    let (auth, client, storage) = open_runtime(cfg, false)?;
    let site_id = client.site_id();
    let url = if let Ok(Some(detail)) = storage.get_issue_detail_for_site(site_id, key) {
        detail.summary.web_url
    } else if auth.is_logged_in() {
        client.get_issue(key).await?.summary.web_url
    } else if !cfg.site_url.trim().is_empty() {
        format!("{}/browse/{key}", cfg.jira_base_url())
    } else {
        bail!("Cannot build web URL. Run `atlassian login` first.");
    };
    open::that(&url).with_context(|| format!("Failed to open browser: {url}"))?;
    println!("Opened in browser: {url}");
    Ok(())
}
