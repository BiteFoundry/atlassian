//! Confluence MCP tool catalog definitions.

use bitefoundry_mcp::McpToolDef;
use serde_json::json;

use super::{
    annotations, catalog_refresh_cost, def, offline_property, refresh_property, text_replacement,
    workflow_tool,
};

pub(super) fn confluence_tools() -> Vec<McpToolDef> {
    let mut tools = confluence_read_tools();
    tools.extend(confluence_write_tools());
    tools
}

fn confluence_read_tools() -> Vec<McpToolDef> {
    let offline_property = offline_property();
    vec![
        def(
            "list_confluence_spaces",
            format!("List accessible Confluence spaces from SQLite cache or refresh from the Confluence API; call this first to discover space keys/IDs for list_space_pages and create_confluence_page. Returns limit items from the cache; pass next_cursor as cursor to continue. {} Returns {{ site_id, spaces, returned, has_more, next_cursor }}.", catalog_refresh_cost("spaces")),
            annotations("List Confluence Spaces", true, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "refresh": refresh_property(),
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of spaces to return (1–1000, default 50)." },
                    "cursor": { "type": "string", "description": "Offset from next_cursor." }
                },
                "additionalProperties": false
            }),
        ),
        def(
            "list_space_pages",
            "List top-level root pages in a Confluence space (call list_confluence_spaces first for space_key; use list_child_pages for direct children of a page). Calls live Confluence by default (at most 250 pages per call; set offline: true for cache-only reads) and caches results; pass next_cursor as cursor to continue (has_children is null when unknown). Returns { site_id, space_key, pages, returned, has_more, next_cursor }.",
            annotations("List Confluence Space Pages", true, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "space_key": { "type": "string", "minLength": 1, "description": "Confluence space key from list_confluence_spaces (e.g. ENG)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 50, "description": "Maximum number of pages to return (1–1000, default 50)." },
                    "cursor": { "type": "string", "description": "Value from next_cursor. Valid only with the same arguments." },
                    "offline": offline_property.clone()
                },
                "required": ["space_key"],
                "additionalProperties": false
            }),
        ),
        def(
            "list_child_pages",
            "List direct child pages of a Confluence page (use list_space_pages for top-level space roots or search_confluence_pages to find a page_id). Calls live Confluence by default (at most 250 pages per call; set offline: true for cache-only reads) and caches results; pass next_cursor as cursor to continue (has_children is null when unknown). Returns { site_id, parent_id, pages, returned, has_more, next_cursor }.",
            annotations("List Confluence Child Pages", true, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "page_id": { "type": "string", "minLength": 1, "description": "Parent Confluence page ID whose direct children to list." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 100, "description": "Maximum number of child pages to return (1–1000, default 100)." },
                    "cursor": { "type": "string", "description": "Value from next_cursor. Valid only with the same arguments." },
                    "offline": offline_property.clone()
                },
                "required": ["page_id"],
                "additionalProperties": false
            }),
        ),
        def(
            "get_confluence_page",
            "Fetch a Confluence page's identifiers, version_number, and full Markdown (live from Confluence by default, or SQLite cache with offline: true). Call this before update_confluence_page to read prev_version; set compact: false for native body, blocks, TOC, comments, and attachments (omitted lists skipped counts, null when unknown). Returns { site_id, detail_stale, page }.",
            annotations("Get Confluence Page", true, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "page_id": { "type": "string", "minLength": 1, "description": "Confluence page ID to fetch." },
                    "offline": offline_property,
                    "compact": { "type": "boolean", "default": true, "description": "Set false for the full response structure." }
                },
                "required": ["page_id"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn confluence_write_tools() -> Vec<McpToolDef> {
    vec![
        def(
            "create_confluence_page",
            "Create a new Confluence page from Markdown via the live Confluence API and cache it locally (call list_confluence_spaces first for space_id_or_key, and optionally list_space_pages for parent_id). Non-idempotent write requiring a unique title within the space. Returns compact { ok, site_id, page } (set compact: false for full details).",
            annotations("Create Confluence Page", false, false, false, true),
            json!({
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
            }),
        ),
        def(
            "update_confluence_page",
            "Update a Confluence page's title or body via the live Confluence API and refresh the local cache (call get_confluence_page first to obtain the current prev_version). Choose at most one body operation (body_markdown, append_markdown, replace_text, or replace_section); set dry_run: true to preview changes with zero remote writes. Returns { ok, site_id, page } or { ok, site_id, dry_run, preview }.",
            annotations("Update Confluence Page", false, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "page_id": { "type": "string", "minLength": 1, "description": "Confluence page ID to update." },
                    "title": { "type": "string", "description": "Optional new title to rename the Confluence page." },
                    "body_markdown": { "type": "string", "description": "Replace the entire body." },
                    "append_markdown": { "type": "string", "description": "Append without converting the original body." },
                    "replace_text": text_replacement(),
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
            }),
        ),
        def(
            "add_confluence_comment",
            "Post a new Markdown footer comment on a Confluence page via the live Confluence API and update the local cache (call search_confluence_pages or get_confluence_page first to obtain page_id). Non-idempotent write that may notify page watchers. Returns { ok, site_id, comment }.",
            annotations("Add Confluence Comment", false, false, false, true),
            json!({
                "type": "object",
                "properties": {
                    "page_id": { "type": "string", "minLength": 1, "description": "Confluence page ID to comment on." },
                    "body_markdown": { "type": "string", "minLength": 1, "description": "Footer comment content formatted in Markdown." }
                },
                "required": ["page_id", "body_markdown"],
                "additionalProperties": false
            }),
        ),
        def(
            "search_confluence_pages",
            "Search Confluence-only pages locally via SQLite FTS5 (default, no network call) or live via CQL when remote: true or cql is provided (use search_all for cross-product Jira + Confluence search). Remote searches cache matching pages automatically; pass cql explicitly for custom expressions (e.g. `customMeta = \"value\"`). Returns { site_id, remote, query, hits } locally or { site_id, remote, cql, pages } remotely.",
            annotations("Search Confluence Pages", true, false, true, true),
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Plain text search query (or compatible standard-field CQL expression)." },
                    "cql": { "type": "string", "description": "Explicit raw CQL expression (e.g. `space = ENG AND title ~ \"Spec\"`). Takes precedence over query." },
                    "remote": { "type": "boolean", "default": false, "description": "Search live Confluence API via CQL; default false searches local cache." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 30, "description": "Maximum number of pages to return (1–1000, default 30)." }
                },
                "additionalProperties": false
            }),
        ),
        def(
            "delete_confluence_page",
            "Permanently delete a Confluence page via the live Confluence API and remove it from the local SQLite cache (call get_confluence_page first to verify page_id). Destructive and irreversible: requires literal confirm: true or validation fails before any network call. Returns { ok, site_id, page_id }.",
            annotations("Delete Confluence Page", false, true, true, true),
            json!({
                "type": "object",
                "properties": {
                    "page_id": { "type": "string", "minLength": 1, "description": "Confluence page ID to permanently delete." },
                    "confirm": { "const": true, "description": "Must be literal boolean true." }
                },
                "required": ["page_id", "confirm"],
                "additionalProperties": false
            }),
        ),
        workflow_tool(
            "upload_confluence_attachment",
            "Upload a local file from disk as an attachment on a Confluence page via the live Confluence API and update the local page cache (call search_confluence_pages or get_confluence_page first for page_id). Non-idempotent write; latency scales with file size. Returns { ok, site_id, page_id, attachments }.",
            annotations("Upload Confluence Attachment", false, false, false, true),
            json!({
                "page_id": {"type": "string", "description": "Confluence page ID to attach the file to."},
                "path": {"type": "string", "description": "Local filesystem path of the file to upload."}
            }),
            &["page_id", "path"],
        ),
        workflow_tool(
            "move_confluence_page",
            "Move a Confluence page under a destination parent page via the live Confluence API and refresh the local page cache (call list_space_pages or get_confluence_page first for IDs). On Data Center, pass current prev_version from get_confluence_page and choose a parent in the same space. Returns { ok, site_id, page }.",
            annotations("Move Confluence Page", false, false, true, true),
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
            annotations("Add Confluence Labels", false, false, true, true),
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
            annotations("Remove Confluence Label", false, false, true, true),
            json!({
                "page_id": {"type": "string", "description": "Confluence page ID to remove the label from."},
                "label": {"type": "string", "description": "Exact Confluence label name to remove."}
            }),
            &["page_id", "label"],
        ),
    ]
}
