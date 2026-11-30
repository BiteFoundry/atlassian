//! 1:1 cross-verification tests preventing drift between Rust code, TUI `?` Help,
//! `README.md`, `docs/MCP.md`, `docs/API.md`, `docs/openapi.yaml`, and `docs/design.md`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use clap::CommandFactory;
use ratatui::{backend::TestBackend, layout::Rect, Terminal};

use atlassian_cli::{
    cli::{Cli, ConfluenceCli},
    config::{AppConfig, Persona, DEFAULT_SERVE_PORT},
    mcp::{self, McpOptions, READ_ONLY_TOOLS},
    serve::ServeOptions,
    ui::{
        action::{registry::ATLASSIAN_ACTION_DESCRIPTORS, ATLASSIAN_ACTIONS},
        app::UiState,
        hitmap::HitMap,
        overlays::{build_help_lines, draw_help_overlay, help_max_scroll_for},
    },
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_doc(rel_path: &str) -> String {
    let path = repo_root().join(rel_path);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
}

/// Extracts the first backticked token (`\`name\``) from every Markdown table row
/// under a level-2 (`## `) section heading (including its `### ` subsections)
/// until the next `## ` heading.
fn parse_markdown_section_table_first_column(doc: &str, heading_prefix: &str) -> BTreeSet<String> {
    let mut in_section = false;
    let mut names = BTreeSet::new();
    for line in doc.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with(heading_prefix) {
            in_section = true;
            continue;
        }
        if in_section && trimmed.starts_with("## ") {
            break;
        }
        if !in_section || !trimmed.starts_with('|') {
            continue;
        }
        let Some(first_cell) = trimmed.split('|').nth(1) else {
            continue;
        };
        let cell = first_cell.trim();
        if let Some(stripped) = cell.strip_prefix('`').and_then(|s| s.strip_suffix('`')) {
            if !stripped.is_empty() {
                names.insert(stripped.to_string());
            }
        }
    }
    names
}

/// Extracts all backticked snake_case tool names listed in bullet items (`- **...`)
/// under the `### MCP Server` section in `README.md`.
fn parse_readme_mcp_tools(readme: &str) -> BTreeSet<String> {
    let mut in_section = false;
    let mut names = BTreeSet::new();
    for line in readme.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("### MCP Server") {
            in_section = true;
            continue;
        }
        if in_section && (trimmed.starts_with("## ") || trimmed.starts_with("### ")) {
            break;
        }
        if !in_section || !trimmed.starts_with("- **") {
            continue;
        }
        let mut rest = trimmed;
        while let Some(start) = rest.find('`') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('`') else {
                break;
            };
            let token = &after[..end];
            if token.contains('_')
                && token
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'_' || b.is_ascii_digit())
            {
                names.insert(token.to_string());
            }
            rest = &after[end + 1..];
        }
    }
    names
}

// ---------------------------------------------------------------------------
// Invariant 1: clap CLI <-> README.md
// ---------------------------------------------------------------------------

#[test]
fn cli_subcommands_and_flags_are_documented_in_readme() {
    let readme = read_doc("README.md");

    let mut cmd = Cli::command();
    cmd.build();
    let mut missing_subcommands = Vec::new();
    let mut subcommand_count = 0usize;
    for sub in cmd.get_subcommands() {
        if sub.is_hide_set() {
            continue;
        }
        let name = sub.get_name();
        if name == "help" {
            continue;
        }
        subcommand_count += 1;
        let backticked = format!("`{name}`");
        let invoked_atl = format!("atlassian {name}");
        let invoked_conf = format!("conf {name}");
        let invoked_confluence = format!("confluence {name}");
        if !readme.contains(&backticked)
            && !readme.contains(&invoked_atl)
            && !readme.contains(&invoked_conf)
            && !readme.contains(&invoked_confluence)
        {
            missing_subcommands.push(name.to_string());
        }
    }
    assert!(
        subcommand_count >= 30,
        "expected >= 30 top-level `atlassian` CLI subcommands, found {subcommand_count}"
    );
    assert!(
        missing_subcommands.is_empty(),
        "`atlassian` CLI subcommands missing from README.md: {missing_subcommands:?}"
    );

    // Also verify all non-hidden top-level subcommands on the `confluence` / `conf` persona.
    let mut conf_cmd = ConfluenceCli::command();
    conf_cmd.build();
    let mut missing_conf_subcommands = Vec::new();
    for sub in conf_cmd.get_subcommands() {
        if sub.is_hide_set() {
            continue;
        }
        let name = sub.get_name();
        if name == "help" {
            continue;
        }
        let backticked = format!("`{name}`");
        let invoked_atl = format!("atlassian {name}");
        let invoked_conf = format!("conf {name}");
        let invoked_confluence = format!("confluence {name}");
        if !readme.contains(&backticked)
            && !readme.contains(&invoked_atl)
            && !readme.contains(&invoked_conf)
            && !readme.contains(&invoked_confluence)
        {
            missing_conf_subcommands.push(name.to_string());
        }
    }
    assert!(
        missing_conf_subcommands.is_empty(),
        "`confluence` CLI subcommands missing from README.md: {missing_conf_subcommands:?}"
    );

    // Every non-hidden global flag on Cli must appear in README.md.
    let mut missing_global_flags = Vec::new();
    for arg in cmd.get_arguments() {
        if !arg.is_global_set() || arg.is_hide_set() {
            continue;
        }
        if let Some(long) = arg.get_long() {
            let flag = format!("--{long}");
            if !readme.contains(&flag) {
                missing_global_flags.push(flag);
            }
        }
    }
    assert!(
        missing_global_flags.is_empty(),
        "Global CLI flags missing from README.md: {missing_global_flags:?}"
    );

    // Key cross-command output flags must also be documented in README.md.
    for flag in [
        "--no-nerd-fonts",
        "--theme",
        "--json",
        "-p",
        "--print",
        "--pager",
    ] {
        assert!(
            readme.contains(flag),
            "expected key CLI flag `{flag}` to be documented in README.md"
        );
    }
}

// ---------------------------------------------------------------------------
// Invariant 2: ATLASSIAN_ACTIONS (ActionRegistry) <-> ? Help <-> README.md
// ---------------------------------------------------------------------------

#[test]
fn action_registry_matches_help_overlay_and_readme() {
    let readme = read_doc("README.md");

    // 1. Every descriptor in ATLASSIAN_ACTION_DESCRIPTORS must appear in ATLASSIAN_ACTIONS.help_groups().
    let help_groups = ATLASSIAN_ACTIONS.help_groups();
    let grouped_count: usize = help_groups.iter().map(|(_, entries)| entries.len()).sum();
    assert_eq!(
        grouped_count,
        ATLASSIAN_ACTION_DESCRIPTORS.len(),
        "ATLASSIAN_ACTIONS.help_groups() count must match ATLASSIAN_ACTION_DESCRIPTORS"
    );

    // 2. Every keyed action in ATLASSIAN_ACTIONS must appear in the formatted `?` Help lines
    //    AND be documented in README.md.
    let mut ui = UiState::from_config_with_persona(&AppConfig::default(), Persona::Jira);
    let help_text: String = build_help_lines(&ui.theme)
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");

    let mut missing_in_help = Vec::new();
    let mut missing_in_readme = Vec::new();
    for desc in ATLASSIAN_ACTION_DESCRIPTORS {
        if desc.keys.is_empty() {
            continue;
        }
        let key_str = desc.keys.join(" ");
        if !help_text.contains(&key_str) {
            missing_in_help.push(format!("{:?} ({key_str})", desc.id));
        }
        let backticked = format!("`{key_str}`");
        if !readme.contains(&backticked) {
            missing_in_readme.push(format!("{:?} ({backticked})", desc.id));
        }
    }
    assert!(
        missing_in_help.is_empty(),
        "ATLASSIAN_ACTIONS entries missing from ? Help render lines: {missing_in_help:?}"
    );
    assert!(
        missing_in_readme.is_empty(),
        "ATLASSIAN_ACTIONS keybindings missing from README.md: {missing_in_readme:?}"
    );

    // 3. Wave S2 UX craft features must be documented in README.md.
    for token in [
        "`z`",
        "`J`",
        "`K`",
        "`Ctrl+D`",
        "`Ctrl+U`",
        "`which-key`",
        "`Shift+Y`",
        "`g j`",
        "`y l`",
    ] {
        assert!(
            readme.contains(token),
            "Wave S2 UX feature {token} missing from README.md"
        );
    }

    // 4. Smoke-render the `?` Help overlay onto a TestBackend (top + scrolled bottom)
    //    and verify every group header appears.
    let area = Rect::new(0, 0, 120, 36);
    let max_scroll = help_max_scroll_for(area);
    let backend = TestBackend::new(area.width, area.height);
    let mut terminal = Terminal::new(backend).expect("create test terminal");
    let mut hitmap = HitMap::default();
    let mut rendered = String::new();
    for scroll in [0u16, max_scroll] {
        ui.help_scroll = scroll;
        hitmap.clear();
        terminal
            .draw(|frame| {
                draw_help_overlay(frame, area, &mut ui, &mut hitmap);
            })
            .expect("render help overlay");
        let buf = terminal.backend().buffer();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                rendered.push_str(buf[(x, y)].symbol());
            }
            rendered.push('\n');
        }
    }
    for (group_title, _) in &help_groups {
        assert!(
            rendered.contains(group_title),
            "? Help TestBackend frame missing group header `{group_title}`"
        );
    }
}

// ---------------------------------------------------------------------------
// Invariant 3: MCP tool definitions <-> docs/MCP.md & README.md
// ---------------------------------------------------------------------------

#[test]
fn mcp_tool_catalog_matches_docs_mcp_and_readme() {
    let mcp_md = read_doc("docs/MCP.md");
    let readme = read_doc("README.md");

    let rust_tools: BTreeSet<String> = mcp::tool_catalog()
        .into_iter()
        .map(|tool| {
            tool.get("name")
                .and_then(|v| v.as_str())
                .expect("MCP tool definition must have string name")
                .to_string()
        })
        .collect();
    let tool_count = rust_tools.len();
    assert!(tool_count > 0, "MCP tool catalog must not be empty");

    // Read-only catalog must exactly match READ_ONLY_TOOLS.
    let ro_catalog: BTreeSet<String> = mcp::tool_catalog_for(McpOptions::READ_ONLY)
        .into_iter()
        .map(|tool| {
            tool.get("name")
                .and_then(|v| v.as_str())
                .expect("MCP read-only tool definition must have string name")
                .to_string()
        })
        .collect();
    let ro_const: BTreeSet<String> = READ_ONLY_TOOLS.iter().map(|s| (*s).to_string()).collect();
    assert_eq!(
        ro_catalog, ro_const,
        "tool_catalog_for(READ_ONLY) drifted from READ_ONLY_TOOLS"
    );
    let ro_count = ro_catalog.len();

    // Bidirectional equality: Rust MCP catalog <-> docs/MCP.md tables under `## Tools`.
    let doc_tools = parse_markdown_section_table_first_column(&mcp_md, "## Tools");
    assert_eq!(
        rust_tools, doc_tools,
        "MCP tool names drifted between src/mcp/catalog.rs and docs/MCP.md"
    );

    // Exact counts in docs/MCP.md.
    let expected_heading = format!("## Tools ({tool_count})");
    assert!(
        mcp_md.contains(&expected_heading),
        "docs/MCP.md missing exact count heading `{expected_heading}`"
    );
    let expected_ro_doc = format!("{ro_count} read-only query tools");
    assert!(
        mcp_md.contains(&expected_ro_doc),
        "docs/MCP.md missing exact read-only count `{expected_ro_doc}`"
    );

    // Exact counts & bidirectional tool list in README.md.
    let expected_highlight_count = format!("{tool_count} tools");
    let expected_section_count =
        format!("Exposes **{tool_count} Jira, Agile, Confluence & unified search tools**");
    let expected_ro_readme = format!("{ro_count} read-only");
    assert!(
        readme.contains(&expected_highlight_count),
        "README.md missing exact MCP tool count `{expected_highlight_count}`"
    );
    assert!(
        readme.contains(&expected_section_count),
        "README.md missing exact MCP section count `{expected_section_count}`"
    );
    assert!(
        readme.contains(&expected_ro_readme),
        "README.md missing exact MCP read-only count `{expected_ro_readme}`"
    );
    let readme_tools = parse_readme_mcp_tools(&readme);
    assert_eq!(
        rust_tools, readme_tools,
        "MCP tool names drifted between src/mcp/catalog.rs and README.md"
    );
}

// ---------------------------------------------------------------------------
// Invariant 4: Default HTTP API port consistency across code & docs
// ---------------------------------------------------------------------------

#[test]
fn default_http_port_is_consistent_across_code_and_docs() {
    // Rust constant <-> ServeOptions::default() <-> clap `serve --port` default (both personas).
    assert_eq!(ServeOptions::default().port, DEFAULT_SERVE_PORT);

    for (persona_name, mut cmd) in [
        ("atlassian", Cli::command()),
        ("confluence", ConfluenceCli::command()),
    ] {
        cmd.build();
        let serve_cmd = cmd
            .get_subcommands()
            .find(|sc| sc.get_name() == "serve")
            .unwrap_or_else(|| panic!("{persona_name} clap must define `serve` subcommand"));
        let port_arg = serve_cmd
            .get_arguments()
            .find(|arg| arg.get_long() == Some("port"))
            .unwrap_or_else(|| panic!("{persona_name} `serve` subcommand must define `--port`"));
        let clap_default = port_arg
            .get_default_values()
            .first()
            .and_then(|v| v.to_str())
            .expect("`serve --port` must have a default value");
        assert_eq!(
            clap_default,
            DEFAULT_SERVE_PORT.to_string(),
            "{persona_name} clap `serve --port` default drifted from config::DEFAULT_SERVE_PORT"
        );
    }

    // Docs consistency across README.md, docs/API.md, docs/openapi.yaml, and docs/design.md.
    let expected_loopback = format!("127.0.0.1:{DEFAULT_SERVE_PORT}");
    for rel_path in [
        "README.md",
        "docs/API.md",
        "docs/openapi.yaml",
        "docs/design.md",
    ] {
        let content = read_doc(rel_path);
        assert!(
            content.contains(&expected_loopback),
            "{rel_path} must document default loopback address `{expected_loopback}`"
        );
    }
}
