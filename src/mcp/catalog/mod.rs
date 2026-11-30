//! MCP tool catalog definitions (37 Jira, Agile, Confluence & unified search tools)
//! backed by [`bitefoundry_mcp`].

mod confluence;
mod jira;

use bitefoundry_mcp::{McpToolDef, ToolAnnotations};
use serde_json::{json, Value};

use super::context::McpOptions;

// ---------------------------------------------------------------------------
// Tool catalog (37 Atlassian tools; 15 read-only)
// ---------------------------------------------------------------------------

pub fn tool_catalog() -> Vec<Value> {
    bitefoundry_mcp::tool_catalog(&tool_defs(), false)
}

pub fn tool_catalog_for(options: McpOptions) -> Vec<Value> {
    bitefoundry_mcp::tool_catalog(&tool_defs(), options.read_only)
}

fn annotations(
    title: &str,
    read_only: bool,
    destructive: bool,
    idempotent: bool,
    open_world: bool,
) -> ToolAnnotations {
    let base = if read_only {
        ToolAnnotations::read_only()
    } else if destructive {
        ToolAnnotations::destructive()
    } else {
        ToolAnnotations::write()
    };
    base.with_title(title)
        .with_idempotent(idempotent)
        .with_open_world(open_world)
}

fn def(
    name: &str,
    description: impl Into<String>,
    tool_annotations: ToolAnnotations,
    input_schema: Value,
) -> McpToolDef {
    let requires_confirm = tool_annotations.destructive_hint;
    McpToolDef::new(name, description, input_schema, tool_annotations)
        .with_requires_confirm(requires_confirm)
}

fn workflow_tool(
    name: &str,
    description: &str,
    tool_annotations: ToolAnnotations,
    properties: Value,
    required: &[&str],
) -> McpToolDef {
    def(
        name,
        description,
        tool_annotations,
        json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }),
    )
}

/// Cost note for the catalog tools whose refresh re-downloads every page of the catalog.
fn catalog_refresh_cost(noun: &str) -> String {
    format!("refresh: true re-downloads the full catalog (one request per page of results; hundreds of {noun} means several requests and seconds of latency). Default reads the local cache with no network call; only an empty cache is fetched.")
}

fn refresh_property() -> Value {
    json!({
        "type": "boolean",
        "default": false,
        "description": "Re-download the full catalog, one request per page of results. Default false reads the local cache."
    })
}

fn text_replacement() -> Value {
    json!({
        "type": "object",
        "description": "Replace one unique occurrence within a single source text node.",
        "properties": {
            "old_text": { "type": "string", "minLength": 1, "description": "Exact unique text snippet to replace within one text node." },
            "new_text": { "type": "string", "description": "Replacement text that substitutes for old_text." }
        },
        "required": ["old_text", "new_text"],
        "additionalProperties": false
    })
}

fn offline_property() -> Value {
    json!({
        "type": "boolean",
        "default": false,
        "description": "Read from local SQLite cache only; default false calls the live API."
    })
}

fn workspace_tools() -> Vec<McpToolDef> {
    vec![
        // --- Unified & Multi-Site ---
        def(
            "list_sites",
            "List all configured Atlassian Cloud and Data Center sites with deployment type, enabled state, and SQLite cache counts (reads local config and cache only, with no network request). Call this first in multi-site workspaces to discover valid site selector IDs or names. Returns { active_site, default_site, sites }.",
            annotations("List Configured Sites", true, false, true, false),
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        ),
        def(
            "search_all",
            "Unified search across Jira issues and Confluence pages using local SQLite FTS5 by default (no network call) or live Jira/Confluence APIs when remote: true (caching returned items). Prefer search_jira_issues for Jira-only JQL/pagination or search_confluence_pages for Confluence-only CQL. Returns { query, scope, site_id, remote, hits }.",
            annotations("Search Jira and Confluence", true, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 1, "description": "Search query text (or JQL/CQL expression when remote is true)." },
                    "scope": { "type": "string", "enum": ["all", "jira", "confluence"], "default": "all", "description": "Products to search: all (default), jira, or confluence." },
                    "remote": { "type": "boolean", "default": false, "description": "Query live Jira/Confluence APIs; default false searches local SQLite cache." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 30, "description": "Maximum number of combined hits to return (1–1000, default 30)." }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        ),
        def(
            "sync_workspace",
            "Synchronize Jira projects, boards, sprints, recent issues, and Confluence spaces & pages into the local SQLite cache (disabled in --read-only mode). Cost: walks every project, board, sprint, your open issues, and every Confluence space (paginated) for each enabled site (or only the site named by site) — tens to hundreds of API requests and typically 10–120 s on large Data Center instances; call once per session or prefer per-item tools / refresh: true. Returns { ok, site_id?, summary, sites?, counts }.",
            annotations("Sync Workspace Cache", false, false, true, true),
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        ),
        def(
            "download_attachment",
            "Download an attachment from a Jira issue (issue_key) or Confluence page (page_id) to local disk (dest_dir or configured download_dir) for direct multimodal agent inspection (disabled in --read-only mode). Call get_jira_issue or get_confluence_page with compact: false first if you need specific attachment IDs or filenames; latency scales with file size. Returns { ok, path, file_name, mime_type, size_bytes, is_image }.",
            annotations("Download Attachment", false, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "issue_key": { "type": "string", "minLength": 1, "description": "Jira issue key (e.g. ENG-42). Provide either issue_key or page_id." },
                    "page_id": { "type": "string", "minLength": 1, "description": "Confluence page ID. Provide either issue_key or page_id." },
                    "attachment_id": { "type": "string", "minLength": 1, "description": "Optional attachment ID or filename to download (defaults to first attachment)." },
                    "dest_dir": { "type": "string", "minLength": 1, "description": "Optional destination directory (defaults to configured download_dir)." }
                },
                "additionalProperties": false
            }),
        ),
    ]
}

pub(super) fn tool_defs() -> Vec<McpToolDef> {
    let mut tools = jira::jira_tools();
    tools.extend(confluence::confluence_tools());
    tools.extend(workspace_tools());

    // Every tool accepts the optional `site` selector; `list_sites` validates it but always
    // lists every site.
    for tool in &mut tools {
        let description = if tool.name == "list_sites" {
            "Accepted for a uniform call shape and checked against the configured sites; every site is listed regardless."
        } else {
            "Optional target Atlassian site ID, name, or URL."
        };
        if let Some(props) = tool
            .input_schema
            .pointer_mut("/properties")
            .and_then(Value::as_object_mut)
        {
            props.insert(
                "site".to_string(),
                json!({ "type": "string", "description": description }),
            );
        }
    }
    tools
}
