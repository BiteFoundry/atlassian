# `atlassian` Engineering Design

This document describes the architecture, verified runtime invariants, design tradeoffs, explicit non-goals, security model, and terminal compatibility contract of `BiteFoundry/atlassian`.

---

## 1. Architecture Overview

`atlassian` compiles into a single dual-persona native binary (`atlassian` / `confluence` / `conf`, crate `atlassian-cli`) that shares one Cloud + Data Center authentication layer, one multi-site Atlassian REST client (`SiteClientPool`), one unified ADF / Confluence Storage XHTML / Jira Wiki Markup ↔ Markdown engine (`src/adf/` + `src/atlassian/body.rs`), one bundled SQLite WAL + 4-reader pool + FTS5 cache (`cache.db`), and one multi-site background sync engine (`src/sync/` + optional IPC daemon `src/daemon.rs`) across four user/agent interfaces: interactive TUI, scriptable CLI, local Axum HTTP JSON API (`127.0.0.1:8789`), and stdio MCP server.

```mermaid
flowchart LR
    subgraph Auth["Auth & Credentials (src/auth.rs)"]
        KR["OS Keychain (keyring)<br/>Windows / macOS / Linux<br/>+ credentials.json (0600)"]
        OAUTH["Cloud OAuth 2.0 (3LO)<br/>+ Shared Cloud Account Token"]
        DC["Data Center PAT / Basic<br/>Separate Jira & Confluence PATs<br/>+ Env Overrides"]
    end

    subgraph Cloud["Atlassian Cloud & Data Center"]
        JIRA["Jira Platform & Agile REST<br/>(v3 Cloud / v2 DC, Boards, Sprints)"]
        CONF["Confluence REST<br/>(v2+v1 Cloud / v1 DC, Spaces, Pages)"]
    end

    subgraph Core["Local Core (Single Binary)"]
        HTTP["reqwest + rustls (SiteClientPool)<br/>Mozilla + OS Roots /<br/>ATLASSIAN_EXTRA_CA_PEM"]
        ADF["Unified Document Engine (src/adf/)<br/>ADF <-> DocBlock AST <-> Markdown<br/>Storage XHTML & Jira Wiki + Partial Edits"]
        SYNC["Multi-Site Sync Engine (src/sync/)<br/>Per-Endpoint Circuit Breakers +<br/>5s Open-Item Watcher + IPC Daemon"]
        DB["SQLite WAL + 4-Reader Pool + FTS5<br/>(src/storage/, cache.db)<br/>trigram / unicode61 + LIKE fallback"]
    end

    subgraph Surfaces["4-in-1 Dual-Persona Interfaces"]
        TUI["Interactive TUI (src/tui.rs, src/ui/)<br/>Ratatui 0.30 + bitefoundry-tui-chrome<br/>Jira Kanban & Confluence Wiki"]
        CLI["Scriptable CLI (src/cli/)<br/>atlassian / conf<br/>--json / -p --print / --pager"]
        API["Local HTTP API (src/serve.rs)<br/>Axum on 127.0.0.1:8789"]
        MCP["MCP Server (src/mcp/)<br/>stdio JSON-RPC 2.0<br/>(37 tools / 15 --read-only)"]
    end

    KR --> HTTP
    OAUTH --> KR
    DC --> HTTP
    HTTP <--> JIRA
    HTTP <--> CONF
    HTTP <--> ADF
    HTTP <--> SYNC
    SYNC <--> DB
    ADF <--> DB
    DB <--> TUI
    DB <--> CLI
    DB <--> API
    DB <--> MCP
    SYNC --> TUI
    SYNC --> API
```

---

## 2. Measured Footprint & Performance Characteristics

All claims below separate **code-verified invariants** (enforced in unit tests) from **reproducible local measurements** (no fabricated benchmark numbers).

### Verified Runtime & Rendering Invariants

- **Zero-wakeup idle loop (`0.0%` steady-state idle UI CPU)**:
  - Terminal input is read on a dedicated OS-blocking `EventReader` (`bitefoundry_tui_chrome::EventReader`, `src/tui.rs`) instead of polling crossterm on a fixed timer.
  - `next_ui_deadline(app, ui, now)` returns `None` whenever no active sync spinner, running task, toast expiry, or `which-key` leader timeout is active, allowing `tokio::select!` to sleep indefinitely until the next input or sync event. Verified by `tui::tests::next_ui_deadline_returns_none_when_idle_and_earliest_when_active` and `tui::tests::event_reader_channel_try_recv_is_non_blocking_and_wakes_immediately`.
- **Two-tier incremental document render cache (`DocRenderCache` + `SectionRenderCache`)**:
  - `src/ui/doc_view.rs` maintains a thread-local `SectionRenderCache` (`FxHashMap<SectionRenderKey, (u64, Arc<[Line<'static>]>)>`, `SECTION_RENDER_CACHE_MAX = 1024` with LRU half-eviction to `512`) so unchanged issue descriptions, wiki bodies, and comment bodies are reused by `Arc` clone without re-parsing Markdown or re-wrapping styled spans.
  - `src/ui/app/state.rs` pairs this with bounded per-pane `DocRenderCache` (`DOC_RENDER_CACHE_MAX = 32`, half-eviction to `16`) storing `CachedRenderedDoc { segments: Arc<[Arc<[Line<'static>]>]>, prefix_sums: Arc<[usize]>, hits: Arc<[CachedLineHit]>, ... }`. Viewport slicing and hit-target lookup run in `O(log S + viewport)` via `prefix_sums.partition_point(...)`.
  - Verified by `ui::issue_view::tests::incremental_issue_cache_reuses_sections_on_scroll_hover_and_single_comment_append` and `ui::confluence_view::tests::incremental_wiki_cache_reuses_sections_on_scroll_hover_and_comment_append`: scrolling, hover movement, and switching back to a recently viewed item incur **0** section re-renders, and appending a single comment re-renders **only** that new comment.
- **Bounded frame pacing & allocation-free layout invalidation**:
  - `FramePacer` (`bitefoundry_tui_chrome::FramePacer`) batches bursts using dual-bounded draining (`BATCH_EVENT_CAP = 4096`, `BATCH_TIME_CAP = 16ms`) with scroll/resize coalescing (`coalesce_pushed_event`).
  - `LayoutSnapshot` is `Copy` (statically enforced via `assert_copy::<LayoutSnapshot>()` in `tui::tests::layout_snapshot_is_copy_and_detects_layout_changes`), so per-event layout invalidation checks perform zero heap allocations.
- **O(log N) FTS5 rowid alignment & concurrent WAL readers**:
  - `src/storage/db.rs` opens a writer connection (`PRAGMA journal_mode = WAL`, `synchronous = NORMAL`, `mmap_size = 64 MiB`, `cache_size = -8000`, `journal_size_limit = 64 MiB`) plus a bounded pool of up to 4 read-only `PRAGMA query_only = ON` connections (`MAX_READER_POOL_SIZE = 4`), and aligns `issues_fts.rowid == issues.rowid` and `pages_fts.rowid == pages.rowid` (`ensure_fts_rowid_aligned`) so cache updates and deletes avoid full-table FTS scans.

### Reproducible Local Measurement Commands

```sh
# 1. Verify zero-wakeup idle deadline, Copy LayoutSnapshot, and incremental issue/wiki render cache invariants
cargo nextest run --all-targets -E 'test(next_ui_deadline) | test(layout_snapshot) | test(incremental_issue_cache) | test(incremental_wiki_cache)'

# 2. Measure stripped release binary size (opt-level="s", lto="fat", codegen-units=1, panic="abort")
cargo build --release --locked
ls -lh target/release/atlassian   # or: (Get-Item target\release\atlassian.exe).Length

# 3. Observe steady-state idle CPU & RSS of the TUI
# Launch `atlassian` (or `conf`), wait ~5s for initial sync to settle, then inspect with `ps -o pid,%cpu,rss,comm` or `Get-Process atlassian`.
```

Qualitatively, `atlassian` replaces multi-tab browser sessions for Jira and Confluence (and their JavaScript SPA bundles and DOM trees) with a single native Rust binary, Ratatui cell diffs, and a shared local SQLite cache.

---

## 3. Core Design Tradeoffs

| Decision | Chosen Design | Alternative Rejected | Rationale |
| --- | --- | --- | --- |
| **ADF / XHTML / Wiki ↔ Markdown + partial native edits** | Unified `DocBlock` AST (`src/adf/`) decodes Atlassian Cloud ADF JSON, Confluence Storage XHTML, and Jira Wiki Markup into readable Markdown/terminal blocks; mutations (`src/atlassian/body.rs`) support full Markdown replacement as well as structure-preserving `append`, single-node `replace_text`, and Cloud ADF `replace_section` (top-level & layout-column headings) with `dry_run` native diffs and `prev_version` conflict checks | Lossy full-page Markdown round-trip on every edit, or forcing callers to author raw ADF JSON | Round-tripping rich Confluence macros, layout columns, and ADF nodes through Markdown would corrupt untouched page structure, while hand-writing ADF JSON is brittle for both humans and AI agents. Partial native edits preserve untouched nodes and fail closed on ambiguity or stale versions (HTTP 409). |
| **Cloud + Data Center unified dialect layer** | Single `AtlassianClient` & `SiteClientPool` (`src/atlassian/`) abstracts Cloud REST v3/v2 + OAuth 2.0 `cloudId` gateways alongside Data Center REST v2/v1 + per-product PATs (`confluence_account_id`), normalizing anonymous HTTP 200 login redirects (`X-AUSERNAME: anonymous`, failed `X-Seraph-LoginReason`, HTML login pages) into HTTP 401 | Separate binaries or Cloud-only support | Enterprise users frequently work across both Atlassian Cloud workspaces and self-hosted Data Center Jira/Confluence instances simultaneously; unified multi-site federation (`Ctrl+S`, `All Sites`) keeps one CLI, TUI, HTTP API, and MCP contract across both. |
| **Compact-by-default CLI/MCP reads vs full HTTP responses** | CLI `--json` and MCP detail reads (`get_jira_issue`, `get_confluence_page`) return compact payloads with full Markdown, an `omitted` summary, and an explicit `hint` (`--full` / `compact: false`), while HTTP `GET /issues/{key}` and `GET /pages/{id}` default to full (`compact=false`, opt-in `?compact=true`) | Dumping full 25 KB raw ADF + comment arrays on every agent tool call | Keeps LLM context windows small and predictable (24× smaller on comment-heavy issues) without breaking REST consumers that expect full `IssueDetail` / `PageDetail` schemas by default. |
| **Multi-site sync with per-endpoint circuit breakers & IPC daemon** | Bounded parallel multi-site sync (`DEFAULT_MULTI_SITE_CONCURRENCY = 4`, `src/sync/multi_site.rs`), independent per-endpoint `CircuitBreakerRegistry` (`JiraProjects`, `JiraAgileBoards`, `JiraIssues`, `ConfluenceSpaces`, `ConfluencePages`), `Retry-After` (`5s–300s`) / exponential backoff (`15s–300s`), a separate 5s open-item revision watcher (`OPEN_ITEM_POLL_SECS = 5`), and optional single-instance IPC daemon (`src/daemon.rs`) | Naive global polling timer that retries failing endpoints aggressively | Isolates `403`/`404` permission gaps (e.g., Jira-only or Confluence-only credentials) from healthy endpoints, avoids `429` storms on large Data Center instances, and lets multiple terminals share one background sync loop. |
| **Crash/size profile & single action registry** | Release profile `opt-level = "s"` + `lto = "fat"` + `strip = "symbols"` + `panic = "abort"`, paired with `TerminalGuard` + panic hook terminal/Kitty cleanup (`src/tui.rs`); static `ATLASSIAN_ACTIONS` (`ActionRegistry` in `src/ui/action/registry.rs`) cross-checked by `tests/docs_sync.rs` | Unwinding panics and separate hand-maintained keymaps, help text, and README tables | Keeps the static binary compact without leaving terminals stuck in raw/mouse mode on crashes, and enforces zero drift across CLI, `?` Help, MCP catalog, default HTTP port, and documentation. |

---

## 4. Explicit Non-Goals

- **No WYSIWYG Confluence macro editor or drag-and-drop whiteboard/diagram authoring**: `atlassian` renders structured text, headings, lists, checklists, tables, panels, code blocks, links, and attachments (with an `H` interactive HTML inspector) rather than embedding a browser editor or whiteboarding canvas.
- **No lossless round-trip of arbitrary unsupported ADF/XHTML macros through full Markdown overwrite**: Full `--body` / `body_markdown` replacement re-encodes from Markdown; preserving complex Confluence layouts, columns, and macros requires the partial edit modes (`--append`, `--replace`, `--replace-section`) rather than full-body replacement.
- **No Jira/Confluence administration console**: Managing project permission schemes, workflow XML, user directories, or Data Center server administration is out of scope.
- **No forced background auto-updater or telemetry**: `atlassian` never silently replaces its own binary in the background (`atlassian update` is strictly user-invoked) and contains no analytics SDKs, crash-report uploads, or phone-home beacons.

---

## 5. Security & Privacy Model

- **Zero telemetry**: Outbound network connections go exclusively to the user's configured Atlassian Cloud / Data Center Jira and Confluence hosts and Atlassian OAuth endpoints (`auth.atlassian.com` / `api.atlassian.com`), plus GitHub Releases only when the user explicitly runs `atlassian update`.
- **Credential isolation, split Data Center PATs & corporate TLS (`src/auth.rs`, `src/atlassian/client.rs`)**:
  - Credentials are stored in the native OS keychain via `keyring` (Windows Credential Manager, macOS Keychain, Linux Secret Service) with an atomic `0600` `credentials.json` fallback (`write_atomic_0600`).
  - Data Center sites support separate Jira and Confluence PATs (`--confluence-pat` stored under `confluence_account_id`, or `ATLASSIAN_CONFLUENCE_PAT`). On multi-site configurations, environment credentials apply only to the matching site URL rather than silently overriding every configured site.
  - TLS trusts bundled Mozilla roots plus the OS native root store and loads enterprise inspection CAs from `ATLASSIAN_EXTRA_CA_PEM`, `SSL_CERT_FILE`, and `NODE_EXTRA_CA_CERTS` (unreadable/invalid bundles log a warning to `stderr` only, keeping `atlassian mcp` `stdout` clean).
- **Hardened local HTTP API (`atlassian serve`, default `127.0.0.1:8789`, `src/serve.rs`)**:
  - Binds to loopback `127.0.0.1:8789` by default. `validate_bind` refuses to start on any non-loopback address unless `--token <secret>` is supplied.
  - When `--token` is set, every endpoint except `GET /health` requires `Authorization: Bearer <token>`.
  - `RequestGuard` enforces loopback `Host` header validation (`127.0.0.1`, `localhost`, `[::1]`; non-loopback `Host` returns `403` to block DNS rebinding) and denies cross-origin browser requests (`403`) unless explicitly allowlisted via exact `--cors-origin <origin>` (`--cors-origin *` is rejected by `normalize_cors_origin`).
- **Authenticated local IPC daemon (`src/daemon.rs`)**:
  - Single-instance daemon IPC (Windows named pipe, Unix domain socket, or loopback TCP fallback) authenticates connecting clients using a per-instance secret file verified in constant time (`bitefoundry_runtime::constant_time_eq`).
- **Read-only MCP mode, strict schema validation & intentional destructive friction**:
  - `atlassian mcp --read-only` restricts both `tools/list` and `tools/call` to the 15 `READ_ONLY_TOOLS` query tools, rejecting write, sync, and download calls before execution.
  - Every MCP tool schema sets `additionalProperties: false` and validates unknown arguments before touching SQLite or the network; write tools reject `site: "all"` so multi-site mutations never fan out ambiguously.
  - Irreversible remote deletion requires explicit friction on every surface: TUI delete (`Del`) uses `ConfirmFriction::DestructiveUppercaseY` (`Shift+Y` or Korean `Shift+ㅛ`, ignoring `Enter` and lowercase `y`) with a structured blast-radius summary (`src/ui/overlays/confirm.rs`); MCP `delete_jira_issue` and `delete_confluence_page` require literal JSON boolean `"confirm": true`; CLI `delete` requires `--yes`.
- **Supply-chain & CI hardening**:
  - Release binaries are compiled with `cargo auditable` (Linux targets built against GLIBC 2.28 via `cargo-zigbuild`) and published with `SHA256SUMS.txt`, GitHub SLSA Build Provenance (`actions/attest-build-provenance`), and npm `--provenance`.
  - Dependencies are audited with `cargo deny` (`.github/workflows/audit.yml`) and pruned with `cargo machete` (`.github/workflows/ci.yml`).
  - All GitHub Actions in `.github/workflows/` are pinned to 40-character commit SHAs with minimal `permissions`, enforced by `actionlint`, `pinact`, and `zizmor` (`persona: "pedantic"`) in `.github/workflows/workflow-security.yml`.

---

## 6. Terminal Compatibility Contract

- **Theme & color degradation (`src/ui/theme.rs`)**:
  - Resolution precedence: `NO_COLOR` (non-empty) > `--theme <name>` > persisted `config.theme_name` > `ThemePreset::Auto` (OSC 11 background luminance detection via `bitefoundry-theme`).
  - Ships **14 built-in themes** plus drop-in custom `.toml` themes from `~/.config/atlassian-cli/themes/` and `~/.config/bitefoundry/themes/`, degrading cleanly across **TrueColor (24-bit)** → **ANSI 256** → **ANSI 16** → **`NO_COLOR`** while overlaying Atlassian `ATLASSIAN_BRAND` tokens (Jira Cobalt `#0052CC` / `#4C9AFF`, Confluence Teal `#008DA6` / `#00B8D9`, Epic Purple `#6554C0` / `#9F6BFF`) on neutral presets.
- **Synchronized frames**:
  - Frame rendering wraps terminal writes in DEC Mode 2026 (`SyncGuard::begin()` from `bitefoundry-tui-chrome`) to prevent partial-frame tearing.
- **Pure ASCII & headless/pipe modes**:
  - `--no-nerd-fonts`, `BITEFOUNDRY_ASCII=1`, or `TERM=dumb` switches chrome icons to pure 7-bit ASCII glyphs.
  - `atlassian view -p` / `conf view -p` (`--print`) and `--pager` render styled ANSI output outside alternate-screen raw mode (honoring `NO_COLOR` and terminal color tier).
- **Inline terminal graphics (`src/tui.rs`, `src/img_preview.rs`)**:
  - Probes and degrades cleanly across **Kitty** → **iTerm2 (`OSC 1337`)** → **Sixel (`DCS q`)** → **24-bit Unicode Half-Blocks (`▀`)**, with `PixelLayerTracker` erasing stale pixel regions on scroll/resize/overlay transitions, supporting flicker-free in-place Sixel crop updates, and gating overlay Z-order (`pixel_graphics_allowed_for_overlays`) so modals never bleed behind pixel graphics.
- **Windows ConPTY & mouse reporting**:
  - `ChromeTerminalGuard` snapshots and restores the original Windows console mode (preserving QuickEdit and avoiding shell corruption) before probing graphics capabilities or enabling mouse capture.
  - `is_actionable_key` filters duplicate `KeyEventKind::Release` events emitted by Windows ConPTY.
  - VT SGR mouse reporting (`bitefoundry-tui-mouse`) and focus change reporting (`EnableFocusChange` / `DisableFocusChange`) provide consistent hover, drag, wheel, and click handling on Windows Terminal, ConPTY, xterm.js, and Unix terminals.
- **Korean 2-beolsik IME normalization**:
  - In non-text command modes, `which-key` leader sequences (`g`, `y`), and destructive confirmation dialogs (`Shift+ㅛ` → `Shift+Y`), Hangul 2-beolsik jamo are normalized to their corresponding ASCII keystrokes (`src/ui/event.rs`, `src/ui/overlays/confirm.rs`), while text-input modes (forms, comments, JQL, search, and filters) pass Hangul through unmodified.
