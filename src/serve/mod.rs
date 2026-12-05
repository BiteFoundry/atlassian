//! Local HTTP JSON API (`atlassian serve` / `confluence serve`, default `127.0.0.1:8789`)
//! powered by `axum` and [`bitefoundry_serve`].

mod query;
mod routes_confluence;
mod routes_jira;
mod routes_workspace;
mod types;

#[cfg(test)]
mod tests;

use std::{net::IpAddr, sync::Arc};

use anyhow::{anyhow, bail, Context, Result};
use axum::{
    extract::State,
    http::StatusCode,
    routing::{get, post, put},
    Json, Router,
};
pub use bitefoundry_serve::ApiError;
use bitefoundry_serve::{
    bind_and_serve, harden_router, normalize_origin, AuthConfig, HardenedServeConfig,
    RequestGuardConfig, ServeAuth, DEFAULT_BIND,
};
use tokio::sync::mpsc;

pub(crate) use self::query::{
    clamp_limit, escape_jql_str, issue_to_hit, looks_like_cql_expr, looks_like_jql_expr,
    page_to_hit,
};
pub use self::types::{
    AssigneeBody, BoardIssuesQuery, BoardsQuery, ChildPagesQuery, CommentBody, CreateIssueBody,
    CreatePageBody, HealthResponse, IssuesQuery, OfflineQuery, PatchIssueBody, RefreshQuery,
    SearchQuery, SiteQuery, SpacePagesQuery, SpacesQuery, SprintsQuery, TransitionBody,
    UpdatePageBody,
};
use crate::{
    atlassian::{body::BodyEditError, client::http_status_code, AtlassianClient, SiteClientPool},
    config::{AppConfig, DeploymentKind},
    models::parse_offset_cursor,
    storage::Storage,
    sync::{self, SyncCommand},
};

#[derive(Debug, Clone)]
pub struct ServeOptions {
    pub bind: String,
    pub port: u16,
    pub token: Option<String>,
    /// `--allow-keyless`: run a loopback server with no bearer token at all instead of
    /// generating one for the session.
    pub allow_keyless: bool,
    /// Exact browser origins ("http://localhost:5173") allowed to call the API cross-origin.
    /// Empty (the default) means no cross-origin browser access at all.
    pub cors_origins: Vec<String>,
    /// `--mcp-allow-write`: expose write tools on `POST /mcp` (read-only by default).
    pub mcp_allow_write: bool,
    /// `--mcp-max-output-chars`: characters in one `/mcp` tool response before truncation.
    pub mcp_max_output_chars: usize,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            bind: DEFAULT_BIND.to_string(),
            port: crate::config::DEFAULT_SERVE_PORT,
            token: None,
            allow_keyless: false,
            cors_origins: Vec::new(),
            mcp_allow_write: false,
            mcp_max_output_chars: bitefoundry_mcp::DEFAULT_MAX_OUTPUT_CHARS,
        }
    }
}

impl ServeOptions {
    fn to_shared(&self) -> bitefoundry_serve::ServeOptions {
        bitefoundry_serve::ServeOptions {
            bind: self.bind.clone(),
            port: self.port,
            token: self.token.clone(),
            allow_keyless: self.allow_keyless,
            allowed_origins: self.cors_origins.clone(),
            accept_x_api_key: false,
            foreign_host_status: StatusCode::FORBIDDEN,
        }
    }
}

/// Validates one `--cors-origin` value and returns it in the canonical form browsers send
/// (`scheme://host[:port]`, default port omitted), backed by [`bitefoundry_serve::normalize_origin`].
pub fn normalize_cors_origin(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed == "*" {
        bail!(
            "`--cors-origin *` is not accepted: every website open in the browser could then call this API with your Atlassian credentials. List exact origins, for example `--cors-origin http://localhost:5173`."
        );
    }
    normalize_origin(trimmed).ok_or_else(|| {
        anyhow!("Invalid `--cors-origin {trimmed}`: expected an exact origin such as http://localhost:5173.")
    })
}

/// Shared state passed to every axum request handler.
pub struct AppState {
    pub config: AppConfig,
    pub client: AtlassianClient,
    pub site_pool: SiteClientPool,
    pub storage: Storage,
}

fn build_inner_router(
    config: AppConfig,
    client: AtlassianClient,
    storage: Storage,
    opts: &ServeOptions,
) -> Router {
    let mcp = crate::mcp::http_router(
        config.clone(),
        client.clone(),
        storage.clone(),
        crate::mcp::McpOptions {
            read_only: !opts.mcp_allow_write,
            max_output_chars: opts.mcp_max_output_chars,
        },
    );
    let site_pool = SiteClientPool::from_config(&config).unwrap_or_else(|_| {
        let auth = client.auth().clone();
        SiteClientPool::new(Vec::new(), move |_| auth.clone(), None, None)
            .expect("empty site pool initialization")
    });
    let state = Arc::new(AppState {
        config,
        client,
        site_pool,
        storage,
    });

    Router::new()
        .route("/health", get(health))
        .route("/api/v1/sites", get(routes_workspace::list_sites))
        .route("/sites", get(routes_workspace::list_sites))
        .route("/myself", get(routes_workspace::get_myself))
        .route("/projects", get(routes_workspace::list_projects))
        .route("/boards", get(routes_workspace::list_boards))
        .route(
            "/boards/{board_id}/sprints",
            get(routes_workspace::list_board_sprints),
        )
        .route(
            "/boards/{board_id}/issues",
            get(routes_workspace::list_board_issues),
        )
        .route(
            "/issues",
            get(routes_jira::list_issues).post(routes_jira::create_issue),
        )
        .route(
            "/issues/{key}",
            get(routes_jira::get_issue)
                .patch(routes_jira::patch_issue)
                .delete(routes_jira::delete_issue),
        )
        .route(
            "/issues/{key}/transitions",
            get(routes_jira::list_transitions).post(routes_jira::transition_issue),
        )
        .route("/issues/{key}/assignee", put(routes_jira::assign_issue))
        .route(
            "/issues/{key}/comments",
            get(routes_jira::list_issue_comments).post(routes_jira::add_issue_comment),
        )
        .route("/spaces", get(routes_confluence::list_spaces))
        .route(
            "/spaces/{space}/pages",
            get(routes_confluence::list_space_pages),
        )
        .route("/pages", post(routes_confluence::create_page))
        .route(
            "/pages/{id}",
            get(routes_confluence::get_page)
                .put(routes_confluence::update_page)
                .delete(routes_confluence::delete_page),
        )
        .route(
            "/pages/{id}/children",
            get(routes_confluence::list_child_pages),
        )
        .route(
            "/pages/{id}/comments",
            get(routes_confluence::list_page_comments).post(routes_confluence::add_page_comment),
        )
        .route("/search", get(routes_workspace::search))
        .route("/sync", post(routes_workspace::sync_workspace))
        .with_state(state)
        .merge(mcp)
}

/// Build the `axum::Router` for the unified Jira & Confluence HTTP JSON API.
///
/// Cross-origin browser requests are refused unless their origin is listed in
/// `opts.cors_origins`; requests without an `Origin` header (curl, agents) are unaffected.
/// `opts.token = None` builds a keyless router (for programmatic callers and tests); CLI
/// invocations go through [`run`], which auto-generates a per-session bearer token on loopback
/// unless `--allow-keyless` is passed.
pub fn build_router(
    config: AppConfig,
    client: AtlassianClient,
    storage: Storage,
    opts: ServeOptions,
) -> Router {
    let bind = opts.bind.trim();
    let bare = bind
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(bind);
    let loopback_bind = bare
        .parse::<IpAddr>()
        .map_or(bare.eq_ignore_ascii_case("localhost"), |ip| {
            ip.is_loopback()
        });

    let auth = match opts
        .token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
    {
        Some(tok) => ServeAuth::Token(tok),
        None => ServeAuth::Keyless,
    };

    let guard = RequestGuardConfig::new(loopback_bind, &opts.cors_origins, StatusCode::FORBIDDEN);
    let hardened_cfg = HardenedServeConfig::new(guard, AuthConfig::new(auth));
    let inner = build_inner_router(config, client, storage, &opts);
    harden_router(inner, &hardened_cfg)
}

/// Start the HTTP JSON API server and background sync engine until stopped.
pub async fn run(
    config: AppConfig,
    client: AtlassianClient,
    storage: Storage,
    opts: ServeOptions,
) -> Result<()> {
    for origin in &opts.cors_origins {
        normalize_cors_origin(origin)?;
    }
    let shared_opts = opts.to_shared();
    let inner = build_inner_router(config.clone(), client.clone(), storage.clone(), &opts);
    let bound = bind_and_serve(inner, &shared_opts)
        .await
        .context("Failed to start atlassian HTTP API server")?;

    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

    // Every enabled site is kept in sync, as the TUI does; one site keeps the single-site engine.
    let targets = SiteClientPool::from_config(&config)
        .map(|pool| sync::sync_targets(&pool))
        .unwrap_or_default();
    let sync_ctl = if targets.len() > 1 {
        sync::spawn_multi_site_sync_engine(
            config,
            targets,
            storage,
            sync::DEFAULT_MULTI_SITE_CONCURRENCY,
            event_tx,
        )
    } else {
        sync::spawn_sync_engine(config, client, storage, event_tx)
    };
    sync_ctl.request(SyncCommand::RefreshAll);

    let addr = bound.local_addr();
    println!("atlassian HTTP API listening on http://{addr}");
    // The secret goes to stderr only, once, and only after the port is ours.
    match bound.auth() {
        ServeAuth::GeneratedToken(token) => {
            eprintln!(
                "atlassian serve: no --token given; generated a bearer token for this session:"
            );
            eprintln!("  {token}");
            eprintln!(
                "  Send it as `Authorization: Bearer <token>` on every route except /health. \
                 Pass --token <SECRET> to choose your own, or --allow-keyless to run without one."
            );
        }
        ServeAuth::Keyless => eprintln!(
            "atlassian serve: running WITHOUT a bearer token (--allow-keyless). Any local process \
             can read and mutate Atlassian Jira & Confluence data through this port."
        ),
        ServeAuth::Token(_) => {}
    }

    bound.serve().await.context("HTTP server error")?;
    Ok(())
}

async fn health(State(state): State<Arc<AppState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        version: env!("CARGO_PKG_VERSION").to_string(),
        deployment: state.config.deployment.as_str().to_string(),
        site_url: state.config.site_url.clone(),
        confluence_url: state.config.effective_confluence_root(),
    })
}

pub(super) fn map_anyhow_error(err: anyhow::Error) -> ApiError {
    if let Some(invalid) = err.downcast_ref::<BodyEditError>() {
        return ApiError::bad_request(invalid.to_string());
    }
    let msg = format!("{err:#}");
    match http_status_code(&err) {
        Some(reqwest::StatusCode::BAD_REQUEST) => ApiError::bad_request(msg),
        Some(reqwest::StatusCode::UNAUTHORIZED) => ApiError::unauthorized(msg),
        Some(reqwest::StatusCode::FORBIDDEN) => ApiError::forbidden(msg),
        Some(reqwest::StatusCode::NOT_FOUND) => ApiError::not_found(msg),
        Some(reqwest::StatusCode::CONFLICT) => ApiError::conflict(msg),
        _ => ApiError::internal(msg),
    }
}

/// Site scope of a request: Ok(None) means every site; a mistyped site is a 400.
/// See [AppConfig::resolve_site_scope].
pub(super) fn resolve_site_id(
    state: &AppState,
    raw_site: Option<&str>,
) -> Result<Option<String>, ApiError> {
    if let Some(found) = raw_site
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
        .and_then(|s| state.site_pool.site_for(s))
    {
        return Ok(Some(found.id.clone()));
    }
    state
        .config
        .resolve_site_scope(raw_site, state.client.site_id())
        .map_err(ApiError::bad_request)
}

/// The client of the one site a write goes to; "site=all" is refused (400).
pub(super) fn resolve_write_client(
    state: &AppState,
    raw_site: Option<&str>,
) -> Result<(String, AtlassianClient), ApiError> {
    state
        .config
        .reject_all_sites_for_write(raw_site)
        .map_err(ApiError::bad_request)?;
    resolve_site_client(state, raw_site)
}

pub(super) fn resolve_single_site_id(
    state: &AppState,
    raw_site: Option<&str>,
) -> Result<String, ApiError> {
    let Some(trimmed) = raw_site.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(state.client.site_id().to_string());
    };
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok(state.client.site_id().to_string());
    }
    if let Some(found) = state.config.find_effective_site(trimmed) {
        return Ok(found.id);
    }
    if trimmed.eq_ignore_ascii_case(state.client.site_id()) {
        return Ok(state.client.site_id().to_string());
    }
    if let Some(found) = state.site_pool.site_for(trimmed) {
        return Ok(found.id.clone());
    }
    Err(ApiError::not_found(format!("site not found: '{trimmed}'")))
}

pub(super) fn resolve_site_client(
    state: &AppState,
    raw_site: Option<&str>,
) -> Result<(String, AtlassianClient), ApiError> {
    let Some(trimmed) = raw_site.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((state.client.site_id().to_string(), state.client.clone()));
    };
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok((state.client.site_id().to_string(), state.client.clone()));
    }
    let canonical = state
        .config
        .find_effective_site(trimmed)
        .map(|s| s.id)
        .unwrap_or_else(|| trimmed.to_string());

    if canonical.eq_ignore_ascii_case(state.client.site_id()) {
        return Ok((state.client.site_id().to_string(), state.client.clone()));
    }
    if let Ok(client) = state.site_pool.client_for(&canonical) {
        return Ok((client.site_id().to_string(), client));
    }
    Err(ApiError::not_found(format!("site not found: '{trimmed}'")))
}

pub(super) async fn run_db<F, T>(storage: &Storage, f: F) -> Result<T, ApiError>
where
    F: FnOnce(Storage) -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    let storage = storage.clone();
    tokio::task::spawn_blocking(move || f(storage))
        .await
        .context("SQLite blocking task panicked")
        .and_then(|res| res)
        .map_err(map_anyhow_error)
}

pub(super) async fn refresh_issue_cache_after_write(
    client: &AtlassianClient,
    storage: &Storage,
    site_id: &str,
    key: &str,
) {
    if let Ok((mut detail, meta)) = client.get_issue_with_meta(key).await {
        let site_id = site_id.to_string();
        let preserve_links = !meta.remote_links_ok;
        let _ = run_db(storage, move |st| {
            st.upsert_issue_detail_for_site_merging(&site_id, &mut detail, preserve_links)
        })
        .await;
    }
}

pub(super) async fn refresh_page_cache_after_write(
    client: &AtlassianClient,
    storage: &Storage,
    site_id: &str,
    page_id: &str,
) {
    if let Ok((mut detail, meta)) = client
        .get_page_with_meta_in_cache(page_id, site_id, storage)
        .await
    {
        let site_id = site_id.to_string();
        let _ = run_db(storage, move |st| {
            st.upsert_page_detail_for_site_with_meta(&site_id, &mut detail, meta)
        })
        .await;
    }
}

pub(super) fn site_name_lookup(config: &AppConfig, site_id: &str) -> Option<String> {
    config
        .find_effective_site(site_id)
        .map(|s| s.display_name().to_string())
}

/// A Data Center listing cursor is an offset; anything else is the caller's mistake (400),
/// not a server failure. Cloud cursors are opaque and go to Atlassian as they are.
pub(super) fn check_listing_cursor(
    client: &AtlassianClient,
    cursor: Option<&str>,
) -> Result<(), ApiError> {
    if client.deployment() == DeploymentKind::DataCenter {
        parse_offset_cursor(cursor).map_err(ApiError::bad_request)?;
    }
    Ok(())
}
