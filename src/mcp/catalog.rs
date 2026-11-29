//! MCP `initialize` metadata and JSON Schema tool catalog definitions.

use serde_json::{json, Value};

use super::context::{
    McpOptions, LATEST_PROTOCOL_VERSION, SERVER_NAME, SUPPORTED_PROTOCOL_VERSIONS,
};

pub(super) fn initialize_result(message: &Value, options: McpOptions) -> Value {
    let requested = message
        .pointer("/params/protocolVersion")
        .and_then(Value::as_str);
    let protocol_version = requested
        .filter(|version| SUPPORTED_PROTOCOL_VERSIONS.contains(version))
        .unwrap_or(LATEST_PROTOCOL_VERSION);

    let instructions = if options.read_only {
        "Atlassian Jira & Confluence read-only tools supporting both Atlassian Cloud and Data Center. Use offline=true for local SQLite cache reads. Write, sync, and attachment download tools are disabled in --read-only mode."
    } else {
        "Atlassian Jira & Confluence tools supporting both Atlassian Cloud and Data Center. Use offline=true for local SQLite cache reads. Destructive operations (delete_jira_issue, delete_confluence_page) require confirm: true."
    };

    json!({
        "protocolVersion": protocol_version,
        "capabilities": {
            "tools": { "listChanged": false }
        },
        "serverInfo": {
            "name": SERVER_NAME,
            "version": env!("CARGO_PKG_VERSION")
        },
        "instructions": instructions
    })
}

// ---------------------------------------------------------------------------
// Tool catalog
// ---------------------------------------------------------------------------

pub(super) fn tool_catalog_for(options: McpOptions) -> Vec<Value> {
    let mut tools = tool_catalog();
    if options.read_only {
        tools.retain(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| options.allows_tool(name))
        });
    }
    tools
}

fn tool_annotations(
    title: &str,
    read_only: bool,
    destructive: bool,
    idempotent: bool,
    open_world: bool,
) -> Value {
    json!({
        "title": title,
        "readOnlyHint": read_only,
        "destructiveHint": destructive,
        "idempotentHint": idempotent,
        "openWorldHint": open_world,
    })
}

fn workflow_tool(
    name: &str,
    description: &str,
    annotations: Value,
    properties: Value,
    required: &[&str],
) -> Value {
    json!({
        "name": name,
        "description": description,
        "annotations": annotations,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
    })
}

/// Cost note for the catalog tools whose refresh re-downloads every page of the catalog.
fn catalog_refresh_cost(noun: &str) -> String {
    format!("refresh: true re-downloads the full catalog (one request per page of results; hundreds of {noun} means several requests and seconds of latency). Default reads the local cache with no network call; only an empty cache is fetched.")
}

pub(super) fn tool_catalog() -> Vec<Value> {
    let refresh_property = json!({
        "type": "boolean",
        "default": false,
        "description": "Re-download the full catalog, one request per page of results. Default false reads the local cache."
    });
    let text_replacement = json!({
        "type": "object",
        "description": "Replace one unique occurrence within a single source text node.",
        "properties": {
            "old_text": { "type": "string", "minLength": 1, "description": "Exact unique text snippet to replace within one text node." },
            "new_text": { "type": "string", "description": "Replacement text that substitutes for old_text." }
        },
        "required": ["old_text", "new_text"],
        "additionalProperties": false
    });
    let offline_property = json!({
        "type": "boolean",
        "default": false,
        "description": "Read from local SQLite cache only; default false calls the live API."
    });
    let mut tools = vec![
        // --- Jira ---
        json!({
            "name": "get_myself",
            "description": "Fetch the currently authenticated Atlassian user profile from the live Jira API and cache it in memory. Use this to verify active credentials or look up your account ID / username (or pass \"me\" to assignee tools). Returns { site_id, user }.",
            "annotations": tool_annotations("Get Authenticated User", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_projects",
            "description": format!("List accessible Jira projects from SQLite cache or refresh from the Jira API; call this first to discover project keys for create_jira_issue, list_boards, or search_jira_issues. Returns limit items from the cache; pass next_cursor as cursor to continue. {} Returns {{ site_id, projects, returned, has_more, next_cursor }}.", catalog_refresh_cost("projects")),
            "annotations": tool_annotations("List Jira Projects", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "refresh": refresh_property.clone(),
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of projects to return (1–1000, default 50)." },
                    "cursor": { "type": "string", "description": "Offset from next_cursor." }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_boards",
            "description": format!("List Jira Agile boards, optionally filtered by project key; call this first to obtain board_id values for list_sprints and get_board_issues. Returns limit items from the cache; pass next_cursor as cursor to continue. {} Returns {{ site_id, boards, returned, has_more, next_cursor }}.", catalog_refresh_cost("boards")),
            "annotations": tool_annotations("List Jira Agile Boards", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Optional Jira project key (e.g. ENG)." },
                    "refresh": refresh_property.clone(),
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of boards to return (1–1000, default 50)." },
                    "cursor": { "type": "string", "description": "Offset from next_cursor." }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_sprints",
            "description": "List active and future sprints for a Jira Agile board (call list_boards first for board_id, then pass sprint_id to get_board_issues or move_jira_issues_to_sprint). Fetches live from Jira by default and caches results (set offline: true for cache-only reads); pass next_cursor as cursor to continue. Returns { site_id, board_id, sprints, returned, has_more, next_cursor }.",
            "annotations": tool_annotations("List Board Sprints", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board_id": { "type": "integer", "description": "Numeric Jira Agile board ID from list_boards." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of sprints to return (1–1000, default 50)." },
                    "cursor": { "type": "string", "description": "Offset from next_cursor." },
                    "offline": offline_property.clone()
                },
                "required": ["board_id"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_board_issues",
            "description": "Fetch issues on a Jira Agile board, optionally filtered by sprint_id (call list_boards and list_sprints first for IDs). Calls live Jira by default (at most 100 issues per page; set offline: true for cache-only reads) and caches the page; pass next_cursor as cursor to continue. Returns { site_id, board_id, sprint_id, issues, returned, has_more, next_cursor }.",
            "annotations": tool_annotations("Get Board Issues", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board_id": { "type": "integer", "description": "Numeric Jira Agile board ID from list_boards." },
                    "sprint_id": { "type": "integer", "description": "Optional numeric sprint ID from list_sprints to filter issues." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of issues to return (1–1000, default 50)." },
                    "cursor": { "type": "string", "description": "Offset from next_cursor." },
                    "offline": offline_property.clone()
                },
                "required": ["board_id"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "search_jira_issues",
            "description": "Search Jira-only issues using explicit JQL (jql), plain text (query), project filter, or offline SQLite cache (use search_all for cross-product Jira + Confluence search). Live calls query Jira and cache returned issues (pass jql for custom fields like `customField = \"foo\"`); offline: true reads the local cache without JQL. Returns { site_id, jql, issues, next_page_token, next_start_at, total } online, or { offline, site_id, hits | issues } offline.",
            "annotations": tool_annotations("Search Jira Issues", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "jql": { "type": "string", "description": "Explicit raw JQL expression (e.g. `customField = \"value\" ORDER BY updated DESC`). Takes precedence over query." },
                    "query": { "type": "string", "description": "Plain text search query (or compatible standard-field JQL expression)." },
                    "project": { "type": "string", "description": "Optional Jira project key filter (e.g. ENG)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of issues to return (1–1000, default 50)." },
                    "page_token": { "type": "string", "description": "Cloud pagination cursor (`next_page_token`). Mutually exclusive with `start_at`." },
                    "start_at": { "type": "integer", "minimum": 0, "description": "Data Center 0-based pagination offset (`next_start_at`). Mutually exclusive with `page_token`." },
                    "offline": { "type": "boolean", "default": false, "description": "Search local SQLite cache only (plain query/project); default false calls Jira." }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_jira_issue",
            "description": "Fetch a Jira issue's key, summary, status, and full Markdown description (live from Jira by default, or SQLite cache with offline: true). Compact mode (default) surfaces omitted counts, standard fields, and populated custom fields (null means count unknown); pass fields: [...] to project specific standard or custom fields by key or display name, or compact: false for the full ticket. Returns { site_id, detail_stale, issue }.",
            "annotations": tool_annotations("Get Jira Issue", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to fetch (e.g. ENG-42)." },
                    "offline": offline_property.clone(),
                    "compact": { "type": "boolean", "default": true, "description": "Set false for the full response structure." },
                    "fields": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 },
                        "description": "Optional list of omitted standard fields, customfield_<id> keys, or custom field display names to project without loading the full ticket."
                    }
                },
                "required": ["key"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "create_jira_issue",
            "description": "Create a new Jira issue from a Markdown description on the live Jira API and cache it locally (call list_projects first to discover valid project_key values). Non-idempotent write; resolves \"me\", display names, or emails for assignee_id when needed. Returns compact { ok, site_id, issue, resolved_assignee? } (set compact: false for full details).",
            "annotations": tool_annotations("Create Jira Issue", false, false, false, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_key": { "type": "string", "minLength": 1, "description": "Target Jira project key (e.g. ENG)." },
                    "issue_type": { "type": "string", "default": "Task", "description": "Jira issue type name, such as Task, Bug, or Story (default Task)." },
                    "summary": { "type": "string", "minLength": 1, "description": "Concise single-line Jira issue title." },
                    "description_markdown": { "type": "string", "description": "Optional issue description formatted in Markdown." },
                    "priority": { "type": "string", "description": "Optional Jira priority name (e.g. High, Medium, Low)." },
                    "assignee_id": { "type": "string", "description": "Account ID or 'me'; a display name or email is resolved when the ID is rejected." },
                    "labels": { "type": "array", "items": { "type": "string" }, "description": "Optional list of Jira label strings to attach." },
                    "parent_key": { "type": "string", "description": "Optional parent or epic issue key (e.g. ENG-10)." },
                    "compact": { "type": "boolean", "default": true, "description": "Set false for the full response structure." }
                },
                "required": ["project_key", "summary"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "update_jira_issue",
            "description": "Update standard Jira issue fields and Markdown description on the live Jira API and refresh the local cache (use update_jira_custom_fields for customfield_<digits> keys). Choose at most one body operation per request (description_markdown, append_markdown, or replace_text); set dry_run: true to preview changes with zero remote writes. Returns { ok, site_id, issue, resolved_assignee? } or { ok, site_id, dry_run, preview }.",
            "annotations": tool_annotations("Update Jira Issue", false, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to update (e.g. ENG-42)." },
                    "summary": { "type": "string", "description": "New single-line title to replace the issue summary." },
                    "description_markdown": { "type": "string", "description": "Replace the entire body." },
                    "append_markdown": { "type": "string", "description": "Append without converting the original body." },
                    "replace_text": text_replacement.clone(),
                    "dry_run": { "type": "boolean", "default": false, "description": "Preview the computed changes without saving." },
                    "priority": { "type": "string", "description": "New Jira priority name (e.g. High, Medium, Low)." },
                    "assignee_id": { "type": ["string", "null"], "description": "Account ID or 'me'; a display name or email is resolved when the ID is rejected." },
                    "labels": { "type": "array", "items": { "type": "string" }, "description": "Replaces all labels; pass [] to clear." },
                    "compact": { "type": "boolean", "default": true, "description": "Set false for the full response structure." }
                },
                "required": ["key"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_jira_transitions",
            "description": "List available workflow transitions for a Jira issue from the live Jira API. Call this before transition_jira_issue to inspect valid transition IDs and target status names for the issue's current workflow state. Returns { site_id, key, transitions }.",
            "annotations": tool_annotations("List Jira Transitions", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to inspect transitions for (e.g. ENG-42)." }
                },
                "required": ["key"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "transition_jira_issue",
            "description": "Transition a Jira issue to a new workflow status on the live Jira API with an optional Markdown comment, then refresh the local cache. Call list_jira_transitions first to look up valid transition IDs or target status names. Returns { ok, site_id, key, transition, transition_id, to_status? }.",
            "annotations": tool_annotations("Transition Jira Issue", false, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to transition (e.g. ENG-42)." },
                    "transition": { "type": "string", "minLength": 1, "description": "Transition ID or target status/transition name." },
                    "comment_markdown": { "type": "string", "description": "Optional Markdown comment posted alongside the workflow transition." }
                },
                "required": ["key", "transition"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "assign_jira_issue",
            "description": "Assign or unassign a Jira issue on the live Jira API and refresh the local cache. assignee_id is required: pass an account ID (Cloud) or username (Data Center), \"me\", or null to unassign (display names or emails are resolved automatically if rejected). Returns { ok, site_id, key, assignee_id, resolved_assignee? }.",
            "annotations": tool_annotations("Assign Jira Issue", false, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to assign or unassign (e.g. ENG-42)." },
                    "assignee_id": { "type": ["string", "null"], "description": "Account ID (Cloud), username (Data Center), or 'me'; a display name or email is resolved when the ID is rejected. null unassigns." }
                },
                "required": ["key", "assignee_id"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "add_jira_comment",
            "description": "Post a new Markdown comment to a Jira issue via the live Jira API and update the local cache (call get_jira_issue or search_jira_issues first to verify the issue key). Non-idempotent write that may notify watchers. Returns { ok, site_id, comment }.",
            "annotations": tool_annotations("Add Jira Comment", false, false, false, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to comment on (e.g. ENG-42)." },
                    "body_markdown": { "type": "string", "minLength": 1, "description": "Comment content formatted in Markdown." }
                },
                "required": ["key", "body_markdown"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "upload_jira_attachment",
            "description": "Upload a local file from disk as an attachment on a Jira issue via the live Jira API and refresh the local issue cache (call get_jira_issue first to confirm the issue key). Non-idempotent write; latency scales with file size. Returns { ok, site_id, key, attachments }.",
            "annotations": tool_annotations("Upload Jira Attachment", false, false, false, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to attach the file to (e.g. ENG-42)." },
                    "path": { "type": "string", "minLength": 1, "description": "Local filesystem path of the file to upload." }
                },
                "required": ["key", "path"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "delete_jira_issue",
            "description": "Permanently delete a Jira issue via the live Jira API and remove it from the local SQLite cache (call get_jira_issue first to verify the key). Destructive and irreversible: requires literal confirm: true or validation fails before any network call. Returns { ok, site_id, key }.",
            "annotations": tool_annotations("Delete Jira Issue", false, true, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to permanently delete (e.g. ENG-42)." },
                    "confirm": { "const": true, "description": "Must be literal boolean true." }
                },
                "required": ["key", "confirm"],
                "additionalProperties": false
            }
        }),
        workflow_tool(
            "set_jira_parent",
            "Set the parent of an existing Jira Cloud issue (or assign an eligible non-subtask issue to an epic on Data Center) via the live Jira API and refresh the local cache. Call search_jira_issues or get_jira_issue first to verify both child and parent keys. Returns { ok, site_id, key, parent_key }.",
            tool_annotations("Set Jira Issue Parent", false, false, true, true),
            json!({
                "key": {"type": "string", "description": "Child Jira issue key to reparent (e.g. ENG-42)."},
                "parent_key": {"type": "string", "description": "Target parent or epic issue key (e.g. ENG-10)."}
            }),
            &["key", "parent_key"],
        ),
        workflow_tool(
            "update_jira_custom_fields",
            "Set explicit customfield_<digits> values on a Jira issue via the live Jira API, read back the saved values, and refresh the local cache (use update_jira_issue for standard fields or description edits). Call get_jira_issue first to discover customfield_<id> keys. Returns { ok, site_id, key, custom_fields }.",
            tool_annotations("Update Jira Custom Fields", false, false, true, true),
            json!({
                "key": {"type": "string", "description": "Jira issue key to update (e.g. ENG-42)."},
                "fields": {
                    "type": "object",
                    "minProperties": 1,
                    "propertyNames": {"pattern": "^customfield_[0-9]+$"},
                    "description": "Non-empty map of customfield_<digits> keys to native JSON values."
                }
            }),
            &["key", "fields"],
        ),
        workflow_tool(
            "create_jira_issue_link",
            "Link two existing Jira issues with a configured link type name (e.g. \"Blocks\", \"Relates\", \"Duplicate\") via the live Jira API and refresh both issues in the local cache. Call search_jira_issues or get_jira_issue first to confirm both issue keys. Returns { ok, site_id, link }.",
            tool_annotations("Create Jira Issue Link", false, false, false, true),
            json!({
                "inward_key": {"type": "string", "description": "Source issue key on inward end (for \"Blocks\", the blocking issue)."},
                "outward_key": {"type": "string", "description": "Target issue key on outward end (for \"Blocks\", the blocked issue)."},
                "link_type": {"type": "string", "description": "Configured Jira link type name (e.g. \"Blocks\", \"Relates\", \"Duplicate\")."}
            }),
            &["inward_key", "outward_key", "link_type"],
        ),
        workflow_tool(
            "move_jira_issues_to_sprint",
            "Move 1–50 existing Jira issues into an open or active sprint via the live Jira Agile API, confirm membership, and refresh the moved issues in the local cache. Call list_sprints first to obtain a valid sprint_id. Returns { ok, site_id, sprint_id, issue_keys }.",
            tool_annotations("Move Jira Issues to Sprint", false, false, true, true),
            json!({
                "sprint_id": {"type": "integer", "minimum": 1, "description": "Numeric target open or active sprint ID from list_sprints."},
                "issue_keys": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 50,
                    "items": {"type": "string"},
                    "description": "Non-empty list of 1–50 Jira issue keys to move."
                }
            }),
            &["sprint_id", "issue_keys"],
        ),
        workflow_tool(
            "add_jira_worklog",
            "Log work in positive seconds against a Jira issue via the live Jira API while retaining the remaining time estimate (accepts optional RFC 3339 started timestamp and Markdown comment). Non-idempotent write; call get_jira_issue first to verify the issue key. Returns { ok, site_id, key, worklog }.",
            tool_annotations("Add Jira Worklog", false, false, false, true),
            json!({
                "key": {"type": "string", "description": "Jira issue key to log work against (e.g. ENG-42)."},
                "seconds": {"type": "integer", "minimum": 1, "maximum": i32::MAX, "description": "Positive integer duration spent in seconds (e.g. 1800 for 30m)."},
                "started": {"type": "string", "format": "date-time", "description": "Optional worklog start timestamp in RFC 3339 format."},
                "comment_markdown": {"type": "string", "description": "Optional Markdown description of the logged work."}
            }),
            &["key", "seconds"],
        ),
        // --- Confluence ---
        json!({
            "name": "list_confluence_spaces",
            "description": format!("List accessible Confluence spaces from SQLite cache or refresh from the Confluence API; call this first to discover space keys/IDs for list_space_pages and create_confluence_page. Returns limit items from the cache; pass next_cursor as cursor to continue. {} Returns {{ site_id, spaces, returned, has_more, next_cursor }}.", catalog_refresh_cost("spaces")),
            "annotations": tool_annotations("List Confluence Spaces", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "refresh": refresh_property.clone(),
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of spaces to return (1–1000, default 50)." },
                    "cursor": { "type": "string", "description": "Offset from next_cursor." }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_space_pages",
            "description": "List top-level root pages in a Confluence space (call list_confluence_spaces first for space_key; use list_child_pages for direct children of a page). Calls live Confluence by default (at most 250 pages per call; set offline: true for cache-only reads) and caches results; pass next_cursor as cursor to continue (has_children is null when unknown). Returns { site_id, space_key, pages, returned, has_more, next_cursor }.",
            "annotations": tool_annotations("List Confluence Space Pages", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_key": { "type": "string", "minLength": 1, "description": "Confluence space key from list_confluence_spaces (e.g. ENG)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of pages to return (1–1000, default 50)." },
                    "cursor": { "type": "string", "description": "Value from next_cursor. Valid only with the same arguments." },
                    "offline": offline_property.clone()
                },
                "required": ["space_key"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_child_pages",
            "description": "List direct child pages of a Confluence page (use list_space_pages for top-level space roots or search_confluence_pages to find a page_id). Calls live Confluence by default (at most 250 pages per call; set offline: true for cache-only reads) and caches results; pass next_cursor as cursor to continue (has_children is null when unknown). Returns { site_id, parent_id, pages, returned, has_more, next_cursor }.",
            "annotations": tool_annotations("List Confluence Child Pages", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "page_id": { "type": "string", "minLength": 1, "description": "Parent Confluence page ID whose direct children to list." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 100, "description": "Maximum number of child pages to return (1–1000, default 100)." },
                    "cursor": { "type": "string", "description": "Value from next_cursor. Valid only with the same arguments." },
                    "offline": offline_property.clone()
                },
                "required": ["page_id"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_confluence_page",
            "description": "Fetch a Confluence page's identifiers, version_number, and full Markdown (live from Confluence by default, or SQLite cache with offline: true). Call this before update_confluence_page to read prev_version; set compact: false for native body, blocks, TOC, comments, and attachments (omitted lists skipped counts, null when unknown). Returns { site_id, detail_stale, page }.",
            "annotations": tool_annotations("Get Confluence Page", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "page_id": { "type": "string", "minLength": 1, "description": "Confluence page ID to fetch." },
                    "offline": offline_property.clone(),
                    "compact": { "type": "boolean", "default": true, "description": "Set false for the full response structure." }
                },
                "required": ["page_id"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "create_confluence_page",
            "description": "Create a new Confluence page from Markdown via the live Confluence API and cache it locally (call list_confluence_spaces first for space_id_or_key, and optionally list_space_pages for parent_id). Non-idempotent write requiring a unique title within the space. Returns compact { ok, site_id, page } (set compact: false for full details).",
            "annotations": tool_annotations("Create Confluence Page", false, false, false, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id_or_key": { "type": "string", "minLength": 1, "description": "Target Confluence space ID or space key (e.g. ENG)." },
                    "parent_id": { "type": "string", "description": "Optional parent Confluence page ID to nest under." },
                    "title": { "type": "string", "minLength": 1, "description": "Unique page title within the target Confluence space." },
                    "body_markdown": { "type": "string", "description": "Optional initial page body formatted in Markdown." },
                    "compact": { "type": "boolean", "default": true, "description": "Set false for the full response structure." }
                },
                "required": ["space_id_or_key", "title"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "update_confluence_page",
            "description": "Update a Confluence page's title or body via the live Confluence API and refresh the local cache (call get_confluence_page first to obtain the current prev_version). Choose at most one body operation (body_markdown, append_markdown, replace_text, or replace_section); set dry_run: true to preview changes with zero remote writes. Returns { ok, site_id, page } or { ok, site_id, dry_run, preview }.",
            "annotations": tool_annotations("Update Confluence Page", false, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "page_id": { "type": "string", "minLength": 1, "description": "Confluence page ID to update." },
                    "title": { "type": "string", "description": "Optional new title to rename the Confluence page." },
                    "body_markdown": { "type": "string", "description": "Replace the entire body." },
                    "append_markdown": { "type": "string", "description": "Append without converting the original body." },
                    "replace_text": text_replacement.clone(),
                    "replace_section": {
                        "type": "object",
                        "description": "Replace content under an exact top-level or layout-column heading on a Confluence Cloud ADF page.",
                        "properties": {
                            "heading": { "type": "string", "minLength": 1, "description": "Exact heading text identifying the section to replace." },
                            "markdown": { "type": "string", "description": "Replacement Markdown body for the matched section." }
                        },
                        "required": ["heading", "markdown"],
                        "additionalProperties": false
                    },
                    "dry_run": { "type": "boolean", "default": false, "description": "Preview the computed changes without saving." },
                    "prev_version": { "type": "integer", "minimum": 1, "description": "Current integer version_number from get_confluence_page (required for body edits)." },
                    "version_message": { "type": "string", "description": "Optional short summary recorded in page version history." },
                    "compact": { "type": "boolean", "default": true, "description": "Set false for the full response structure." }
                },
                "required": ["page_id"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "add_confluence_comment",
            "description": "Post a new Markdown footer comment on a Confluence page via the live Confluence API and update the local cache (call search_confluence_pages or get_confluence_page first to obtain page_id). Non-idempotent write that may notify page watchers. Returns { ok, site_id, comment }.",
            "annotations": tool_annotations("Add Confluence Comment", false, false, false, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "page_id": { "type": "string", "minLength": 1, "description": "Confluence page ID to comment on." },
                    "body_markdown": { "type": "string", "minLength": 1, "description": "Footer comment content formatted in Markdown." }
                },
                "required": ["page_id", "body_markdown"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "search_confluence_pages",
            "description": "Search Confluence-only pages locally via SQLite FTS5 (default, no network call) or live via CQL when remote: true or cql is provided (use search_all for cross-product Jira + Confluence search). Remote searches cache matching pages automatically; pass cql explicitly for custom expressions (e.g. `customMeta = \"value\"`). Returns { site_id, remote, query, hits } locally or { site_id, remote, cql, pages } remotely.",
            "annotations": tool_annotations("Search Confluence Pages", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Plain text search query (or compatible standard-field CQL expression)." },
                    "cql": { "type": "string", "description": "Explicit raw CQL expression (e.g. `space = ENG AND title ~ \"Spec\"`). Takes precedence over query." },
                    "remote": { "type": "boolean", "default": false, "description": "Search live Confluence API via CQL; default false searches local cache." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 30, "description": "Maximum number of pages to return (1–1000, default 30)." }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "delete_confluence_page",
            "description": "Permanently delete a Confluence page via the live Confluence API and remove it from the local SQLite cache (call get_confluence_page first to verify page_id). Destructive and irreversible: requires literal confirm: true or validation fails before any network call. Returns { ok, site_id, page_id }.",
            "annotations": tool_annotations("Delete Confluence Page", false, true, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "page_id": { "type": "string", "minLength": 1, "description": "Confluence page ID to permanently delete." },
                    "confirm": { "const": true, "description": "Must be literal boolean true." }
                },
                "required": ["page_id", "confirm"],
                "additionalProperties": false
            }
        }),
        workflow_tool(
            "upload_confluence_attachment",
            "Upload a local file from disk as an attachment on a Confluence page via the live Confluence API and update the local page cache (call search_confluence_pages or get_confluence_page first for page_id). Non-idempotent write; latency scales with file size. Returns { ok, site_id, page_id, attachments }.",
            tool_annotations("Upload Confluence Attachment", false, false, false, true),
            json!({
                "page_id": {"type": "string", "description": "Confluence page ID to attach the file to."},
                "path": {"type": "string", "description": "Local filesystem path of the file to upload."}
            }),
            &["page_id", "path"],
        ),
        workflow_tool(
            "move_confluence_page",
            "Move a Confluence page under a destination parent page via the live Confluence API and refresh the local page cache (call list_space_pages or get_confluence_page first for IDs). On Data Center, pass current prev_version from get_confluence_page and choose a parent in the same space. Returns { ok, site_id, page }.",
            tool_annotations("Move Confluence Page", false, false, true, true),
            json!({
                "page_id": {"type": "string", "description": "Confluence page ID to move."},
                "parent_id": {"type": "string", "description": "Destination parent Confluence page ID."},
                "prev_version": {"type": "integer", "minimum": 1, "description": "Current integer version_number from get_confluence_page (required on Data Center)."}
            }),
            &["page_id", "parent_id"],
        ),
        workflow_tool(
            "add_confluence_labels",
            "Add one or more global labels to an existing Confluence page via the live Confluence API while preserving existing labels, then refresh the local cache. Call search_confluence_pages or get_confluence_page first for page_id. Returns { ok, site_id, page_id, added }.",
            tool_annotations("Add Confluence Labels", false, false, true, true),
            json!({
                "page_id": {"type": "string", "description": "Confluence page ID to add labels to."},
                "labels": {
                    "type": "array",
                    "minItems": 1,
                    "items": {"type": "string"},
                    "description": "Non-empty list of global label names to add."
                }
            }),
            &["page_id", "labels"],
        ),
        workflow_tool(
            "remove_confluence_label",
            "Remove one exact global label name from an existing Confluence page via the live Confluence API and refresh the local page cache (call get_confluence_page first to inspect existing labels). Reversible metadata edit; use add_confluence_labels to restore a label. Returns { ok, site_id, page_id, removed }.",
            tool_annotations("Remove Confluence Label", false, false, true, true),
            json!({
                "page_id": {"type": "string", "description": "Confluence page ID to remove the label from."},
                "label": {"type": "string", "description": "Exact Confluence label name to remove."}
            }),
            &["page_id", "label"],
        ),
        // --- Unified & Multi-Site ---
        json!({
            "name": "list_sites",
            "description": "List all configured Atlassian Cloud and Data Center sites with deployment type, enabled state, and SQLite cache counts (reads local config and cache only, with no network request). Call this first in multi-site workspaces to discover valid site selector IDs or names. Returns { active_site, default_site, sites }.",
            "annotations": tool_annotations("List Configured Sites", true, false, true, false),
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "search_all",
            "description": "Unified search across Jira issues and Confluence pages using local SQLite FTS5 by default (no network call) or live Jira/Confluence APIs when remote: true (caching returned items). Prefer search_jira_issues for Jira-only JQL/pagination or search_confluence_pages for Confluence-only CQL. Returns { query, scope, site_id, remote, hits }.",
            "annotations": tool_annotations("Search Jira and Confluence", true, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 1, "description": "Search query text (or JQL/CQL expression when remote is true)." },
                    "scope": { "type": "string", "enum": ["all", "jira", "confluence"], "default": "all", "description": "Products to search: all (default), jira, or confluence." },
                    "remote": { "type": "boolean", "default": false, "description": "Query live Jira/Confluence APIs; default false searches local SQLite cache." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 30, "description": "Maximum number of combined hits to return (1–1000, default 30)." }
                },
                "required": ["query"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "sync_workspace",
            "description": "Synchronize Jira projects, boards, sprints, recent issues, and Confluence spaces & pages into the local SQLite cache (disabled in --read-only mode). Cost: walks every project, board, sprint, your open issues, and every Confluence space (paginated) for each enabled site (or only the site named by site) — tens to hundreds of API requests and typically 10–120 s on large Data Center instances; call once per session or prefer per-item tools / refresh: true. Returns { ok, site_id?, summary, sites?, counts }.",
            "annotations": tool_annotations("Sync Workspace Cache", false, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "download_attachment",
            "description": "Download an attachment from a Jira issue (issue_key) or Confluence page (page_id) to local disk (dest_dir or configured download_dir) for direct multimodal agent inspection (disabled in --read-only mode). Call get_jira_issue or get_confluence_page with compact: false first if you need specific attachment IDs or filenames; latency scales with file size. Returns { ok, path, file_name, mime_type, size_bytes, is_image }.",
            "annotations": tool_annotations("Download Attachment", false, false, true, true),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "issue_key": { "type": "string", "minLength": 1, "description": "Jira issue key (e.g. ENG-42). Provide either issue_key or page_id." },
                    "page_id": { "type": "string", "minLength": 1, "description": "Confluence page ID. Provide either issue_key or page_id." },
                    "attachment_id": { "type": "string", "minLength": 1, "description": "Optional attachment ID or filename to download (defaults to first attachment)." },
                    "dest_dir": { "type": "string", "minLength": 1, "description": "Optional destination directory (defaults to configured download_dir)." }
                },
                "additionalProperties": false
            }
        }),
    ];

    // Every tool accepts the optional `site` selector; `list_sites` validates it but always
    // lists every site.
    for tool in &mut tools {
        let is_list_sites = tool
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| n == "list_sites");
        let description = if is_list_sites {
            "Accepted for a uniform call shape and checked against the configured sites; every site is listed regardless."
        } else {
            "Optional target Atlassian site ID, name, or URL."
        };
        if let Some(props) = tool
            .pointer_mut("/inputSchema/properties")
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
