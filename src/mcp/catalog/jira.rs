//! Jira and Jira Agile MCP tool catalog definitions.

use bitefoundry_mcp::McpToolDef;
use serde_json::json;

use super::{
    annotations, catalog_refresh_cost, def, offline_property, refresh_property, text_replacement,
    workflow_tool,
};

pub(super) fn jira_tools() -> Vec<McpToolDef> {
    let mut tools = jira_read_tools();
    tools.extend(jira_core_write_tools());
    tools.extend(jira_workflow_tools());
    tools
}

fn jira_read_tools() -> Vec<McpToolDef> {
    let refresh_property = refresh_property();
    let offline_property = offline_property();
    vec![
        def(
            "get_myself",
            "Fetch the currently authenticated Atlassian user profile from the live Jira API and cache it in memory. Use this to verify active credentials or look up your account ID / username (or pass \"me\" to assignee tools). Returns { site_id, user }.",
            annotations("Get Authenticated User", true, false, true, true),
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        ),
        def(
            "list_projects",
            format!("List accessible Jira projects from SQLite cache or refresh from the Jira API; call this first to discover project keys for create_jira_issue, list_boards, or search_jira_issues. Returns limit items from the cache; pass next_cursor as cursor to continue. {} Returns {{ site_id, projects, returned, has_more, next_cursor }}.", catalog_refresh_cost("projects")),
            annotations("List Jira Projects", true, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "refresh": refresh_property.clone(),
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of projects to return (1–1000, default 50)." },
                    "cursor": { "type": "string", "description": "Offset from next_cursor." }
                },
                "additionalProperties": false
            }),
        ),
        def(
            "list_boards",
            format!("List Jira Agile boards, optionally filtered by project key; call this first to obtain board_id values for list_sprints and get_board_issues. Returns limit items from the cache; pass next_cursor as cursor to continue. {} Returns {{ site_id, boards, returned, has_more, next_cursor }}.", catalog_refresh_cost("boards")),
            annotations("List Jira Agile Boards", true, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Optional Jira project key (e.g. ENG)." },
                    "refresh": refresh_property,
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of boards to return (1–1000, default 50)." },
                    "cursor": { "type": "string", "description": "Offset from next_cursor." }
                },
                "additionalProperties": false
            }),
        ),
        def(
            "list_sprints",
            "List active and future sprints for a Jira Agile board (call list_boards first for board_id, then pass sprint_id to get_board_issues or move_jira_issues_to_sprint). Fetches live from Jira by default and caches results (set offline: true for cache-only reads); pass next_cursor as cursor to continue. Returns { site_id, board_id, sprints, returned, has_more, next_cursor }.",
            annotations("List Board Sprints", true, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "board_id": { "type": "integer", "description": "Numeric Jira Agile board ID from list_boards." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of sprints to return (1–1000, default 50)." },
                    "cursor": { "type": "string", "description": "Offset from next_cursor." },
                    "offline": offline_property.clone()
                },
                "required": ["board_id"],
                "additionalProperties": false
            }),
        ),
        def(
            "get_board_issues",
            "Fetch issues on a Jira Agile board, optionally filtered by sprint_id (call list_boards and list_sprints first for IDs). Calls live Jira by default (at most 100 issues per page; set offline: true for cache-only reads) and caches the page; pass next_cursor as cursor to continue. Returns { site_id, board_id, sprint_id, issues, returned, has_more, next_cursor }.",
            annotations("Get Board Issues", true, false, true, true),
            json!({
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
            }),
        ),
        def(
            "search_jira_issues",
            "Search Jira-only issues using explicit JQL (jql), plain text (query), project filter, or offline SQLite cache (use search_all for cross-product Jira + Confluence search). Live calls query Jira and cache returned issues (pass jql for custom fields like `customField = \"foo\"`); offline: true reads the local cache without JQL. Returns { site_id, jql, issues, next_page_token, next_start_at, total } online, or { offline, site_id, hits | issues } offline.",
            annotations("Search Jira Issues", true, false, true, true),
            json!({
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
            }),
        ),
        def(
            "get_jira_issue",
            "Fetch a Jira issue's key, summary, status, and full Markdown description (live from Jira by default, or SQLite cache with offline: true). Compact mode (default) surfaces omitted counts, standard fields, and populated custom fields (null means count unknown); pass fields: [...] to project specific standard or custom fields by key or display name, or compact: false for the full ticket. Returns { site_id, detail_stale, issue }.",
            annotations("Get Jira Issue", true, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to fetch (e.g. ENG-42)." },
                    "offline": offline_property,
                    "compact": { "type": "boolean", "default": true, "description": "Set false for the full response structure." },
                    "fields": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 },
                        "description": "Optional list of omitted standard fields, customfield_<id> keys, or custom field display names to project without loading the full ticket."
                    }
                },
                "required": ["key"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn jira_core_write_tools() -> Vec<McpToolDef> {
    vec![
        def(
            "create_jira_issue",
            "Create a new Jira issue from a Markdown description on the live Jira API and cache it locally (call list_projects first to discover valid project_key values). Non-idempotent write; resolves \"me\", display names, or emails for assignee_id when needed. Returns compact { ok, site_id, issue, resolved_assignee? } (set compact: false for full details).",
            annotations("Create Jira Issue", false, false, false, true),
            json!({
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
            }),
        ),
        def(
            "update_jira_issue",
            "Update standard Jira issue fields and Markdown description on the live Jira API and refresh the local cache (use update_jira_custom_fields for customfield_<digits> keys). Choose at most one body operation per request (description_markdown, append_markdown, or replace_text); set dry_run: true to preview changes with zero remote writes. Returns { ok, site_id, issue, resolved_assignee? } or { ok, site_id, dry_run, preview }.",
            annotations("Update Jira Issue", false, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to update (e.g. ENG-42)." },
                    "summary": { "type": "string", "description": "New single-line title to replace the issue summary." },
                    "description_markdown": { "type": "string", "description": "Replace the entire body." },
                    "append_markdown": { "type": "string", "description": "Append without converting the original body." },
                    "replace_text": text_replacement(),
                    "dry_run": { "type": "boolean", "default": false, "description": "Preview the computed changes without saving." },
                    "priority": { "type": "string", "description": "New Jira priority name (e.g. High, Medium, Low)." },
                    "assignee_id": { "type": ["string", "null"], "description": "Account ID or 'me'; a display name or email is resolved when the ID is rejected." },
                    "labels": { "type": "array", "items": { "type": "string" }, "description": "Replaces all labels; pass [] to clear." },
                    "expected_updated": { "type": "string", "description": "summary.updated_at from your last read; the update is refused with zero writes when the issue changed since." },
                    "compact": { "type": "boolean", "default": true, "description": "Set false for the full response structure." }
                },
                "required": ["key"],
                "additionalProperties": false
            }),
        ),
        def(
            "list_jira_transitions",
            "List available workflow transitions for a Jira issue from the live Jira API. Call this before transition_jira_issue to inspect valid transition IDs and target status names for the issue's current workflow state. Returns { site_id, key, transitions }.",
            annotations("List Jira Transitions", true, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to inspect transitions for (e.g. ENG-42)." }
                },
                "required": ["key"],
                "additionalProperties": false
            }),
        ),
        def(
            "transition_jira_issue",
            "Transition a Jira issue to a new workflow status on the live Jira API with an optional Markdown comment, then refresh the local cache. Call list_jira_transitions first to look up valid transition IDs or target status names. Returns { ok, site_id, key, transition, transition_id, to_status? }.",
            annotations("Transition Jira Issue", false, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to transition (e.g. ENG-42)." },
                    "transition": { "type": "string", "minLength": 1, "description": "Transition ID or target status/transition name." },
                    "comment_markdown": { "type": "string", "description": "Optional Markdown comment posted alongside the workflow transition." }
                },
                "required": ["key", "transition"],
                "additionalProperties": false
            }),
        ),
        def(
            "assign_jira_issue",
            "Assign or unassign a Jira issue on the live Jira API and refresh the local cache. assignee_id is required: pass an account ID (Cloud) or username (Data Center), \"me\", or null to unassign (display names or emails are resolved automatically if rejected). Returns { ok, site_id, key, assignee_id, resolved_assignee? }.",
            annotations("Assign Jira Issue", false, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to assign or unassign (e.g. ENG-42)." },
                    "assignee_id": { "type": ["string", "null"], "description": "Account ID (Cloud), username (Data Center), or 'me'; a display name or email is resolved when the ID is rejected. null unassigns." }
                },
                "required": ["key", "assignee_id"],
                "additionalProperties": false
            }),
        ),
        def(
            "add_jira_comment",
            "Post a new Markdown comment to a Jira issue via the live Jira API and update the local cache (call get_jira_issue or search_jira_issues first to verify the issue key). Non-idempotent write that may notify watchers. Returns { ok, site_id, comment }.",
            annotations("Add Jira Comment", false, false, false, true),
            json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to comment on (e.g. ENG-42)." },
                    "body_markdown": { "type": "string", "minLength": 1, "description": "Comment content formatted in Markdown." }
                },
                "required": ["key", "body_markdown"],
                "additionalProperties": false
            }),
        ),
        def(
            "upload_jira_attachment",
            "Upload a local file from disk as an attachment on a Jira issue via the live Jira API and refresh the local issue cache (call get_jira_issue first to confirm the issue key). Non-idempotent write; latency scales with file size. Returns { ok, site_id, key, attachments }.",
            annotations("Upload Jira Attachment", false, false, false, true),
            json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to attach the file to (e.g. ENG-42)." },
                    "path": { "type": "string", "minLength": 1, "description": "Local filesystem path of the file to upload." }
                },
                "required": ["key", "path"],
                "additionalProperties": false
            }),
        ),
        def(
            "delete_jira_issue",
            "Permanently delete a Jira issue via the live Jira API and remove it from the local SQLite cache (call get_jira_issue first to verify the key). Destructive and irreversible: requires literal confirm: true or validation fails before any network call. Returns { ok, site_id, key }.",
            annotations("Delete Jira Issue", false, true, true, true),
            json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1, "description": "Jira issue key to permanently delete (e.g. ENG-42)." },
                    "confirm": { "const": true, "description": "Must be literal boolean true." }
                },
                "required": ["key", "confirm"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn jira_workflow_tools() -> Vec<McpToolDef> {
    vec![
        workflow_tool(
            "set_jira_parent",
            "Set the parent of an existing Jira Cloud issue (or assign an eligible non-subtask issue to an epic on Data Center) via the live Jira API and refresh the local cache. Call search_jira_issues or get_jira_issue first to verify both child and parent keys. Returns { ok, site_id, key, parent_key }.",
            annotations("Set Jira Issue Parent", false, false, true, true),
            json!({
                "key": {"type": "string", "description": "Child Jira issue key to reparent (e.g. ENG-42)."},
                "parent_key": {"type": "string", "description": "Target parent or epic issue key (e.g. ENG-10)."}
            }),
            &["key", "parent_key"],
        ),
        workflow_tool(
            "update_jira_custom_fields",
            "Set explicit customfield_<digits> values on a Jira issue via the live Jira API, read back the saved values, and refresh the local cache (use update_jira_issue for standard fields or description edits). Call get_jira_issue first to discover customfield_<id> keys. Returns { ok, site_id, key, custom_fields }.",
            annotations("Update Jira Custom Fields", false, false, true, true),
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
            annotations("Create Jira Issue Link", false, false, false, true),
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
            annotations("Move Jira Issues to Sprint", false, false, true, true),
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
            annotations("Add Jira Worklog", false, false, false, true),
            json!({
                "key": {"type": "string", "description": "Jira issue key to log work against (e.g. ENG-42)."},
                "seconds": {"type": "integer", "minimum": 1, "maximum": i32::MAX, "description": "Positive integer duration spent in seconds (e.g. 1800 for 30m)."},
                "started": {"type": "string", "format": "date-time", "description": "Optional worklog start timestamp in RFC 3339 format."},
                "comment_markdown": {"type": "string", "description": "Optional Markdown description of the logged work."}
            }),
            &["key", "seconds"],
        ),
    ]
}
