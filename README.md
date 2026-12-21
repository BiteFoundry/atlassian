<div align="center">

# `@bitefoundry/atlassian`

**Read and edit Jira issues and Confluence pages from the terminal. Connect agents through MCP, including a read-only mode.**

[![npm version](https://img.shields.io/npm/v/%40bitefoundry%2Fatlassian?style=flat-square&color=0052CC)](https://www.npmjs.com/package/@bitefoundry/atlassian)
[![platforms](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-24292F?style=flat-square)](https://github.com/BiteFoundry/atlassian/blob/master/docs/NPM.md)
[![Rust & Ratatui](https://img.shields.io/badge/built%20with-Rust%20%2B%20Ratatui-DEA584?style=flat-square&logo=rust)](https://github.com/BiteFoundry/atlassian/blob/master/Cargo.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-00875A?style=flat-square)](https://github.com/BiteFoundry/atlassian/blob/master/LICENSE)
[![BiteFoundry/atlassian MCP server](https://glama.ai/mcp/servers/BiteFoundry/atlassian/badges/score.svg)](https://glama.ai/mcp/servers/BiteFoundry/atlassian)

[BiteFoundry](https://bitefoundry.dev/#app-atlassian) · [Watch 35s Launch Film](https://bitefoundry.dev/#app-atlassian) · [Latest release notes](https://github.com/BiteFoundry/atlassian/releases/latest)

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://bitefoundry.dev/assets/demos/atlassian-dark.avif?v=20261221-4" type="image/avif">
  <source media="(prefers-color-scheme: light)" srcset="https://bitefoundry.dev/assets/demos/atlassian-light.avif?v=20261221-4" type="image/avif">
  <img alt="Atlassian TUI Demo" src="https://bitefoundry.dev/assets/demos/atlassian.gif?v=20261221-4">
</picture>

</div>

---

## Highlights

| Pillar | Capabilities |
| :--- | :--- |
| **Minimal-Chrome TUI** | Dual-persona binary (`atlassian` / `confluence` / `conf`) with multi-column **Kanban Board**, **Issues & JQL Explorer**, **Confluence Space & Page Tree + TOC**, **Multi-Site Federation (`Ctrl+S`)** across Cloud OAuth 2.0 + Data Center PAT, **Link Extractor (`u`)**, **File Picker (`Ctrl+F`)** with `zoxide` jump, **Command Palette (`Ctrl+P`)**, and a **Live-Preview Theme Picker (`Ctrl+T` / `T`)** across **14 built-in themes** (including Terminal Inherit `default`) plus drop-in custom `.toml` themes. |
| **High-Res Terminal Images** | Inline attachment previews for Jira issues & Confluence pages via **Kitty Graphics**, **iTerm2**, **Sixel**, and **24-bit Truecolor Half-Block (`▀`)** fallback (`v` HD modal & `--preview-images`). |
| **Local SQLite FTS5 + IPC Daemon** | Embedded SQLite WAL + FTS5 cache (`cache.db`) with instant offline unified search across Jira issues & Confluence pages (including `<3`-char CJK/Korean fallback), plus single-instance background sync IPC daemon (`atlassian daemon start`). |
| **4-in-1 Agent Interface** | Same binary powers the **Interactive TUI**, scriptable **`--json` / `-p` `--print` / `--pager` CLI**, local **HTTP JSON API** (`atlassian serve`, `127.0.0.1:8789`, Bearer auth), and **stdio MCP server** (`atlassian mcp`, **37 tools** / **15 read-only** with `confirm: true` delete guards). |

---

## Quick Start

Install native binaries (`atlassian`, `confluence`, `conf`) via your preferred method — see [bitefoundry.dev/atlassian](https://bitefoundry.dev/atlassian) for all install options:

```bash
# Homebrew (macOS / Linux)
brew install bitefoundry/tap/atlassian

# Zero-Node shell installer (macOS / Linux)
curl -fsSL https://bitefoundry.dev/i | sh -s atlassian

# npm (macOS / Linux / Windows)
npm i -g @bitefoundry/atlassian
```

```powershell
# Zero-Node PowerShell installer (Windows)
& ([scriptblock]::Create((irm https://bitefoundry.dev/w))) atlassian
```

```bash
# 2. Authenticate interactively — or pass flags for Cloud API Token, Data Center PAT, or OAuth 2.0
atlassian login

# Non-interactive examples:
# Atlassian Cloud API Token:
atlassian login --url https://acme.atlassian.net --email you@acme.com --token "$ATLASSIAN_API_TOKEN"
# Data Center / Server PAT:
atlassian login --url https://jira.acme.internal --confluence-url https://wiki.acme.internal --deployment datacenter --pat "$ATLASSIAN_PAT"
# Atlassian Cloud OAuth 2.0 (3LO) with multi-site discovery:
atlassian login --oauth --client-id "$ATLASSIAN_OAUTH_CLIENT_ID"

# 3. Launch the TUI (Jira Kanban or Confluence Wiki persona)
atlassian     # Jira Kanban Board & Issue Explorer
conf          # Confluence Space Tree & Wiki Reader (full alias: confluence)

# Optional: install short shell aliases (`j` -> atlassian, `cf` -> conf)
atlassian alias install
# After reloading your shell: `j` opens Jira TUI, `cf` opens Confluence TUI
```

```sh
atlassian ENG-42 -j          # shorthand for: atlassian view ENG-42 --json
conf 40211 -j                # shorthand for: conf view 40211 --json
```

Read a Jira issue or Confluence page in compact JSON (passing a Jira key like `ENG-42` to `atlassian` or a numeric page ID like `40211` to `conf` opens `view` automatically). Both report omitted fields and include a hint for retrieving full detail. For full detail, add `-f` / `--full` in the CLI or pass `compact: false` to `get_jira_issue` in MCP.

> **Short Shell Aliases (`j` & `cf`):** Run `atlassian alias install` to add guarded `j` (Jira) and `cf` (Confluence) functions to your PowerShell, Zsh, Bash, or Fish profile without global PATH collisions—typing `j` launches Jira TUI, `cf` launches Confluence TUI, and `j ENG-42 -j` / `cf 40211 -j` work directly. Customize names with `--jira` / `--conf`, preview with `--dry-run`, or print raw shell code via `atlassian init <powershell|zsh|bash|fish>`.

---

## Data Center & Corporate Networks

**Separate Jira and Confluence PATs.** Data Center PATs are per application, so a Jira PAT does not work on Confluence. Pass the Confluence PAT with `--confluence-pat`: it is checked against Confluence before anything is saved, stored under its own credential account (`--confluence-account`, default `<account>-confluence`), and linked from the site as `confluence_account_id` in `config.toml`. Requests under the Confluence URL then use it, while Jira keeps the site's own credential. Cloud sites reject `--confluence-pat`, because one Cloud credential covers both products.

```bash
atlassian login --url https://jira.acme.internal --confluence-url https://wiki.acme.internal --deployment datacenter --pat "$JIRA_PAT" --confluence-pat "$CONFLUENCE_PAT"
# Add a Confluence PAT to a site that is already logged in (its Jira credential is reused):
atlassian login --site <site-id> --confluence-pat "$CONFLUENCE_PAT"
```

`ATLASSIAN_CONFLUENCE_PAT` (alias `CONFLUENCE_PAT`) supplies the Confluence PAT of a Data Center site from the environment and takes precedence over a stored `confluence_account_id`. A Confluence-only server needs no Jira credential: `conf login --url https://wiki.acme.internal --deployment datacenter --pat "$CONFLUENCE_PAT"` verifies the login against Confluence. When a server answers HTTP 200 as an anonymous user (`X-AUSERNAME: anonymous`, a failed `X-Seraph-LoginReason`, or an HTML login page instead of JSON), the request fails as HTTP 401 instead of returning an empty result; on Confluence the message points to `--confluence-pat` and `ATLASSIAN_CONFLUENCE_PAT`.

With two or more sites configured, environment credentials no longer override every site. `ATLASSIAN_PAT` / `JIRA_PAT` (or `ATLASSIAN_API_TOKEN` + `ATLASSIAN_EMAIL`) take precedence only on the site whose URL matches `ATLASSIAN_SITE_URL` / `JIRA_URL` (when neither is set, the top-level `site_url` in `config.toml`); every other site uses its stored credential and falls back to the environment only when it has none. `ATLASSIAN_CONFLUENCE_PAT` applies to that same site, or to the site whose Confluence URL matches `ATLASSIAN_CONFLUENCE_URL`.

**Corporate root CAs.** TLS trusts the OS certificate store plus the bundled Mozilla roots. For a private root CA, set `ATLASSIAN_EXTRA_CA_PEM` to a PEM bundle path (or to the PEM text itself). `SSL_CERT_FILE` and `NODE_EXTRA_CA_CERTS` are read as PEM bundle paths too, and every variable that is set is loaded. A bundle that cannot be read or parsed is skipped with a warning on `stderr`. An untrusted server certificate fails with `TLS certificate for <host> is not trusted (...)`, which names these variables.

**Config location.** `ATLASSIAN_CONFIG_DIR` replaces the default config directory: `config.toml` and the `credentials.json` fallback live there, and the SQLite cache moves to `<dir>/<profile>/cache.db`.

**Diagnostics.** `atlassian doctor --probe` asks Jira and Confluence separately who the credential belongs to, and prints the TLS roots in use (with each extra CA bundle and its certificate count), the config directory and whether `ATLASSIAN_CONFIG_DIR` set it, and any separate Confluence credential account. With `--json` it reports `tls`, `config_dir_source`, `confluence_credential_account`, `env_credentials.applies_to_site` (the site the environment credentials are primary for), and `probe_confluence_me` / `probe_confluence_error` next to the Jira `probe_me` / `probe_error`. `atlassian whoami --json` adds `confluence_user` and `identity` (`ok`, `anonymous`, `unauthorized`, `not_found`, `error`, or `skipped` for each product).

`doctor` also reports cache errors and detects supported network filesystems on Linux. On those filesystems SQLite uses DELETE journal mode to avoid WAL locking issues.

---

## Built for AI Agents (MCP & `--json` CLI)

Most Jira and Confluence integrations break agents in predictable ways: dumping 25 KB of raw ADF JSON per issue, corrupting Confluence layouts on write, overwriting concurrent edits, or exposing destructive tools with no safety rail. `@bitefoundry/atlassian` is engineered around those exact failure modes:

| Agent Capability | What It Does |
| :--- | :--- |
| **Compact by Default (24× smaller reads)** | `get_jira_issue`, `get_confluence_page`, CLI `view --json`, and create/edit writes return compact JSON by default (**1,076 B vs 25,834 B** on a 20-comment issue), with an explicit `omitted` summary and a `hint` to fetch full detail (`--full` / `compact: false`). |
| **Structure-Preserving Edits + `dry_run`** | Update a single Confluence heading with `replace_section` (including inside Cloud layout columns) or surgical `replace_text`, guard against concurrent edits with `prev_version`, and preview native `before`/`after` diffs via `dry_run: true` / `--dry-run` with zero remote writes. |
| **Read-Only MCP & Delete Guards** | Start `atlassian mcp --read-only` to expose only the **15 query tools** and reject write, sync, and download calls before execution. Destructive delete tools require literal boolean `confirm: true`. |
| **Cloud + Data Center Ergonomics** | Works on both Atlassian Cloud and Data Center (PAT), resolves `"me"`, display names, or emails for Jira assignees, lists candidate IDs for ambiguous transitions, auto-escapes plain-text JQL/CQL queries, and emits structured `{ok:false, error:{code, message, http_status?, details?}}` JSON on `--json` runtime failures. |
| **Shared Human + Agent Local Cache** | TUI, CLI, HTTP, and MCP share one SQLite WAL + FTS5 cache—let an agent triage issues or draft Confluence updates, then review them immediately in the terminal UI (`atlassian` / `conf`). |

---

## Keybindings Cheat Sheet

Powered by a single `ATLASSIAN_ACTIONS` registry with live **`which-key`** leader popups (`g`, `y`), pane zoom (`z`), preview scrolling (`J` / `K` / `Ctrl+D` / `Ctrl+U`), and intentional **`Shift+Y`** destructive confirmation:

| Key | Action | Context |
| :--- | :--- | :--- |
| `1` `2` `3` `4` `5` `6` | Switch tabs: Board / Issues / My Work / Wiki / Search / Directory (`Ctrl+1`–`6`) | Global |
| `g j` / `g b` / `g c` | `which-key` Go: Jira Issues / Kanban Board / Confluence Wiki | Global |
| `g s` / `g d` / `g x` / `g g` / `G` | `which-key` Go: Sidebar / Detail / Cross-Linked Jira↔Confluence / Top / Bottom | Global |
| `Tab` / `Shift+Tab` / `Backspace` | Cycle focus across Nav rail, Main canvas, and Detail/TOC drawer / navigate back | Global |
| `y l` / `y i` / `y m` / `y y` | `which-key` Yank: Copy URL / Issue Key or Page ID / Markdown body / quick body copy | Global |
| `J` / `K` / `Ctrl+D` / `Ctrl+U` | Scroll preview pane 3 lines or half-page without leaving Nav (`J` focuses JQL bar in Main/Detail) | Nav / Preview |
| `h` `j` `k` `l` / Arrows | Navigate Kanban columns, cards, issue lists, and page trees (`h` toggles inline link hrefs in Main/Detail) | Board / Lists / Tree |
| `m` / `i` / `a` | Transition issue status / Assign to me / Pick assignee | Jira |
| `c` / `n` / `e` / `Del` | Add comment / Create issue or child page / Edit (`$EDITOR`) / Delete (`Shift+Y` confirm) | Jira / Confluence |
| `Space` / `t` / `z` | Expand or collapse Confluence tree node / toggle Detail drawer or TOC / toggle pane zoom | Global / Confluence |
| `/` | Filter the issue list, or the SPACES pane when it has focus (`~` = personal spaces; `Enter` opens, `Esc` clears, then closes) | Issues / Confluence |
| `u` / `v` / `H` / `A` / `Ctrl+F` / `d` | Link Extractor / Image Preview / HTML Preview / Attachments / File Picker / Download | Global |
| `o` / `.` / `p` / `r` | Open in Browser / Context Menu / Pin or Unpin Project or Space / Sync All | Global |
| `Ctrl+B` / `Ctrl+S` / `Ctrl+P / :` | Toggle left sidebar / Multi-Site Switcher (`All Sites`) / Command Palette | Global |
| `Ctrl+T T` / `Ctrl+, ,` / `U` / `?` / `q` | Live-Preview Theme Picker / Settings / Check Updates / Keyboard Shortcuts Help / Quit | Global |

### Themes & Customization

Press `Ctrl+T` or `T` inside the TUI to browse **14 built-in themes** with live preview (`default` Terminal Inherit, `midnight-dark`, `obsidian-dark`, `daylight-light`, `warm-paper`, `catppuccin-mocha`, `catppuccin-latte`, `tokyo-night`, `gruvbox-dark`, `gruvbox-light`, `nord`, `dracula`, `everforest-dark`, `rose-pine`), plus `ANSI 256/16` and `NO_COLOR`.

```bash
# Override theme or force pure 7-bit ASCII chrome icons for legacy terminals
atlassian --theme tokyo-night
conf --theme default --no-nerd-fonts   # inherit terminal colors + ASCII icons
```

Drop custom `.toml` theme files into `~/.config/atlassian-cli/themes/*.toml` (or `~/.config/bitefoundry/themes/*.toml` to share across all BiteFoundry apps) — they appear automatically in the Theme Picker with a `[User]` badge.

In the Confluence nav rail, press `/` while the SPACES section has focus to filter spaces by key or name as you type; `Enter` opens the selected space and `Esc` clears the filter, then closes it.

---

## CLI, HTTP API & MCP

### CLI (`--json` ready)

```bash
# Multi-site management, auth & diagnostics
atlassian sites list --json
atlassian whoami --json
atlassian doctor
atlassian sync --json
atlassian tui                     # launch TUI explicitly
atlassian logout

# Jira projects, boards, sprints, issue search and edits
atlassian projects --json
atlassian boards --project ENG --json
atlassian sprints 7 --json
atlassian board 7 --json
atlassian issues --jql "project = ENG AND sprint in openSprints()" --json
atlassian search "migration runbook" --json
atlassian view ENG-101 --json
atlassian view ENG-101 --json --full
atlassian view ENG-101 -p         # --print styled ANSI to stdout (or --pager)
atlassian create "Investigate latency" --project ENG --json
atlassian edit ENG-101 --append "Confirm monitoring before rollout." --dry-run
atlassian transition ENG-101 "In Review" --comment "Canary 50% green"
atlassian assign ENG-101 me --json
atlassian comment ENG-101 "Verified in staging" --json
atlassian attach ENG-101 ./architecture.png
atlassian download ENG-101 --dir ./downloads --json
atlassian preview ENG-101         # inline image attachment preview
atlassian preview-file ./architecture.png
atlassian open ENG-101
atlassian delete ENG-101 --yes --json

# Confluence spaces, pages and versioned edits (also available under `atlassian wiki ...`)
conf spaces --json
conf pages ENG --json
conf view 40211 --json
conf view 40211 --json --full
conf view 40211 --print --pager
# This example uses page.version_number 7.
conf edit 40211 --prev-version 7 --replace "canary" "canary-verified"
# Preview replacing the body under a top-level Confluence Cloud heading.
confluence edit 40211 --prev-version 7 --replace-section "Rollout" "Verify the canary." --dry-run

# Jira issue relationships, sprint and time (also available under `conf jira ...`)
atlassian parent ENG-101 ENG-9 --json
atlassian custom-fields ENG-101 --fields-file ./fields.json --json
atlassian link ENG-101 ENG-102 --type Blocks --json
atlassian move-to-sprint 42 ENG-101 ENG-102 --json
atlassian log-work ENG-101 --seconds 1800 --json

# Confluence page metadata and files
conf move 40211 40100 --json
conf labels 40211 --add ops --add rollout --json
conf labels 40211 --remove rollout --json
conf attach 40211 ./checklist.txt --json

# Background sync daemon & self-updater
atlassian daemon start
atlassian update --check
```

Add `--dry-run` to print the pending changes as JSON before saving.

When a `--json` command fails at runtime, `stdout` emits a single JSON error object (`{"ok": false, "error": {"code", "message", "http_status"?, "details"?}}`) alongside the `stderr` message with exit code `1`. Argument parsing errors exit with code `2` and print parser diagnostics to `stderr` only. Write commands (`create`, `edit`, `wiki create`, `wiki edit`) return compact JSON by default; pass `--json --full` (or `compact: false` in MCP) for the full structure.

If you are upgrading from 0.3.x, change shell commands such as `jira view ENG-101 --json` to `atlassian view ENG-101 --json`. In MCP settings, change `"command": "jira"` to `"command": "atlassian"` and keep the `mcp` argument.

If you are upgrading from 0.5.x, `atlassian view --json` and `conf view --json` now return compact JSON by default (with `omitted` counts and a `hint`). Pass `--full` (for example `atlassian view ENG-101 --json --full`) in scripts that expect the full structure. `projects --json`, `boards --json`, and MCP `list_projects` / `list_boards` default to 50 items with `has_more` and `next_cursor`; pass `--limit 1000` / `limit: 1000` and continue with `cursor` when needed. `has_children` on page summaries can now be `null` when unknown.

For Jira, `fields.json` maps explicit field IDs to JSON values, such as `{"customfield_10100":3}`. The Data Center parent command sets a Jira Software epic on an eligible issue. Confluence Data Center page moves take `--prev-version` from the current page read and require a parent in the same space. [Operation details and supported APIs](https://github.com/BiteFoundry/atlassian/blob/master/docs/MCP.md#incremental-jira-and-confluence-operations)

### Local HTTP JSON API (`atlassian serve`)

```bash
atlassian serve --bind 127.0.0.1 --port 8789 --token "$API_TOKEN"
# Search Jira issues and Confluence pages together.
curl -H "Authorization: Bearer $API_TOKEN" "http://127.0.0.1:8789/search?q=gateway&scope=all"
```

See the [HTTP endpoint catalog](https://github.com/BiteFoundry/atlassian/blob/master/docs/API.md) and the [OpenAPI schema](https://github.com/BiteFoundry/atlassian/blob/master/docs/openapi.yaml).

### MCP Server (`atlassian mcp`)

Exposes **37 Jira, Agile, Confluence & unified search tools** over newline-delimited stdio JSON-RPC 2.0 — or **15 read-only query tools** with `--read-only`:

- **Jira (20):** `get_myself`, `list_projects`, `list_boards`, `list_sprints`, `get_board_issues`, `search_jira_issues`, `get_jira_issue`, `create_jira_issue`, `update_jira_issue`, `list_jira_transitions`, `transition_jira_issue`, `assign_jira_issue`, `add_jira_comment`, `upload_jira_attachment`, `delete_jira_issue`, `set_jira_parent`, `update_jira_custom_fields`, `create_jira_issue_link`, `move_jira_issues_to_sprint`, `add_jira_worklog`
- **Confluence (13):** `list_confluence_spaces`, `list_space_pages`, `list_child_pages`, `get_confluence_page`, `create_confluence_page`, `update_confluence_page`, `add_confluence_comment`, `search_confluence_pages`, `delete_confluence_page`, `upload_confluence_attachment`, `move_confluence_page`, `add_confluence_labels`, `remove_confluence_label`
- **Unified (4):** `search_all`, `sync_workspace`, `list_sites`, `download_attachment`

```bash
# Claude Code (full access / read-only mode)
claude mcp add atlassian -- atlassian mcp
claude mcp add atlassian-ro -- atlassian mcp --read-only
```

```json
{
  "mcpServers": {
    "atlassian": {
      "command": "atlassian",
      "args": ["mcp"]
    }
  }
}
```

Pass `["mcp", "--read-only"]` in `args` to restrict the session to the 15 read-only tools and reject write, sync, and download calls before execution.

Set `--max-output-chars <CHARS>` to change the default 512,000-character tool response budget. Successful tool calls expose JSON through `structuredContent` alongside text when the JSON fits. For larger results, the server tries trimming a result array and reporting how many items it omitted. If the JSON still exceeds the budget, the response displays truncated text.

Both CLI `--json` detail views (`atlassian view`, `atlassian wiki view`, `conf view`) and the two MCP detail tools (`get_jira_issue`, `get_confluence_page`) return compact responses with identifying fields, full Markdown, an `omitted` summary, and a `hint` by default. Pass `--json --full` in the CLI or `compact: false` in MCP for native body data and the full structure. In `omitted`, a `null` count means the collection could not be confirmed in full (failed or truncated subresource).

See the [MCP tool catalog and argument schemas](https://github.com/BiteFoundry/atlassian/blob/master/docs/MCP.md), [architecture and tradeoffs](https://github.com/BiteFoundry/atlassian/blob/master/docs/design.md), and [npm packaging details](https://github.com/BiteFoundry/atlassian/blob/master/docs/NPM.md).

---

## Security & Privacy

- The CLI can read credentials from environment variables, the OS keyring, or the local `credentials.json` file. Login saves credentials to the local file for headless sessions. Keep that file and the profile's `cache.db` private. The cache contains downloaded Jira and Confluence content.
- `atlassian serve` binds to loopback by default and generates a session bearer token if you omit `--token`. Use `--allow-keyless` only when all local callers can be trusted.
- Use `atlassian mcp --read-only` for agents that only need to query Atlassian data. The MCP client receives the tool results, which can contain private workspace content.

### Verifying Release Binaries

Download the asset and its matching `SHA256SUMS.txt` from the same GitHub Release. Current releases provide GitHub build-provenance attestations for the archives (`.tar.gz` and `.zip`), the standalone Windows x64 executable `atlassian.exe`, and `SHA256SUMS.txt`. npm packages publish with `--provenance`.

```sh
# For an archive, replace atlassian.exe with the downloaded archive filename.
gh attestation verify atlassian.exe --repo BiteFoundry/atlassian
gh attestation verify SHA256SUMS.txt --repo BiteFoundry/atlassian

# Run in the download directory and confirm the asset filename prints OK.
sha256sum -c SHA256SUMS.txt --ignore-missing
```

The Windows executable ships without an Authenticode signature. Verify it before running.

---

## `@bitefoundry` Enterprise Terminal Suite

| Package | Commands | Workspace | Interfaces |
| :--- | :--- | :--- | :--- |
| [`@bitefoundry/teams`](https://github.com/BiteFoundry/teams) | `teams` | Microsoft Teams (Chats, Channels, Meetings & Threads) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/outlook`](https://github.com/BiteFoundry/outlook) | `outlook` | Microsoft Outlook (Mail, Calendar & Contacts) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/onenote`](https://github.com/BiteFoundry/onenote) | `onenote` | Microsoft OneNote (Notebooks, Sections & Pages) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/sharepoint`](https://github.com/BiteFoundry/sharepoint) | `sharepoint`, `bitefoundry-onedrive` | Microsoft SharePoint & OneDrive (Sites, Libraries & Lists) | TUI · CLI · HTTP · MCP |
| **`@bitefoundry/atlassian`** *(this repo)* | `atlassian`, `confluence`, `conf` | Atlassian Jira (Kanban, Sprints, JQL) & Confluence Wiki | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/gdocs`](https://github.com/BiteFoundry/google) | `gdocs` | Google Docs | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/linear`](https://github.com/BiteFoundry/linear) | `linear` | Linear (Issues, Cycles, Projects & Triage) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/notion`](https://github.com/BiteFoundry/notion) | `notion` | Notion (Editorial Pages, Interactive Blocks & Databases) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/obsidian`](https://github.com/BiteFoundry/obsidian) | `bitefoundry-obsidian` | Obsidian (Local Vaults, Backlinks & Interactive Knowledge Graph) | TUI · CLI · HTTP · MCP |

---

> **Disclaimer:** Unofficial terminal client for Atlassian Jira & Confluence. Not affiliated with, endorsed by, or sponsored by Atlassian.
