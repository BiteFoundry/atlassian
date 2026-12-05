//! Confluence CLI subcommand and workflow argument definitions.

use std::path::PathBuf;

use clap::Subcommand;

use super::PageBodyArgs;

#[derive(Subcommand, Debug)]
pub enum WikiCommand {
    /// List Confluence spaces
    Spaces {
        #[arg(short = 'r', long)]
        refresh: bool,
        #[arg(short = 'n', long, default_value_t = 50)]
        limit: usize,
        /// Pagination offset cursor from next_cursor
        #[arg(long)]
        cursor: Option<String>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// List root pages in a space or child pages under a parent page
    #[command(visible_alias = "tree")]
    Pages {
        space: Option<String>,
        #[arg(short = 'p', long)]
        parent: Option<String>,
        #[arg(short = 'n', long, default_value_t = 50)]
        limit: usize,
        /// Pagination cursor from next_cursor
        #[arg(long)]
        cursor: Option<String>,
        #[arg(short = 'o', long)]
        offline: bool,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Read a Confluence page
    #[command(visible_aliases = ["read", "cat"])]
    View {
        page_id: String,
        #[arg(long = "preview-images")]
        preview_images: bool,
        #[arg(short = 'o', long)]
        offline: bool,
        /// Render styled ANSI output to stdout (honors NO_COLOR and terminal color tier)
        #[arg(short = 'p', long = "print", conflicts_with = "json")]
        print: bool,
        /// Pipe styled ANSI output through $PAGER (defaults to `less -FRX` on Unix)
        #[arg(long = "pager", conflicts_with = "json")]
        pager: bool,
        #[arg(short = 'j', long)]
        json: bool,
        /// Accepted for compatibility: compact is the default for --json
        #[arg(long, requires = "json")]
        compact: bool,
        /// Return the full structure: native body, blocks, comments, attachments
        #[arg(short = 'f', long, requires = "json", conflicts_with = "compact")]
        full: bool,
    },
    /// Create a new Confluence page
    #[command(visible_alias = "new")]
    Create {
        /// Page title (shorthand for --title)
        #[arg(
            value_name = "TITLE",
            allow_hyphen_values = true,
            conflicts_with = "title",
            required_unless_present = "title"
        )]
        title_pos: Option<String>,
        #[arg(short = 's', long)]
        space: Option<String>,
        #[arg(short = 'p', long)]
        parent: Option<String>,
        #[arg(short = 't', long, allow_hyphen_values = true)]
        title: Option<String>,
        #[arg(short = 'b', long, allow_hyphen_values = true)]
        body: Option<String>,
        #[arg(long = "body-file")]
        body_file: Option<PathBuf>,
        #[arg(short = 'j', long)]
        json: bool,
        /// Return the full structure: native body, blocks, comments, attachments
        #[arg(short = 'f', long, requires = "json")]
        full: bool,
    },
    /// Edit a Confluence page
    #[command(visible_alias = "e")]
    Edit {
        page_id: String,
        #[arg(short = 't', long, allow_hyphen_values = true)]
        title: Option<String>,
        #[command(flatten)]
        body: PageBodyArgs,
        /// Current page version from view (required for body edits; optional for title/message-only edits)
        #[arg(long = "prev-version")]
        prev_version: Option<i32>,
        #[arg(short = 'm', long, allow_hyphen_values = true)]
        message: Option<String>,
        #[arg(short = 'j', long)]
        json: bool,
        /// Return the full structure: native body, blocks, comments, attachments
        #[arg(short = 'f', long, requires = "json")]
        full: bool,
    },
    /// Add a comment to a Confluence page
    #[command(visible_alias = "c")]
    Comment {
        page_id: String,
        #[arg(allow_hyphen_values = true, required_unless_present = "body_file")]
        body: Option<String>,
        /// Read the comment Markdown from a file (`-` reads stdin)
        #[arg(long = "body-file", value_name = "PATH", conflicts_with = "body")]
        body_file: Option<PathBuf>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Attach a file to a Confluence page
    Attach {
        page_id: String,
        file: PathBuf,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Download attachments from a Confluence page
    #[command(visible_alias = "dl")]
    Download {
        page_id: String,
        #[arg(long = "attachment-id")]
        attachment_id: Option<String>,
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Delete a Confluence page
    Delete {
        page_id: String,
        #[arg(short = 'y', long)]
        yes: bool,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Search Confluence pages (for custom raw CQL, pass `--cql`, e.g. `atlassian wiki search 'customMeta = "foo"' --cql`)
    #[command(visible_alias = "q")]
    Search {
        #[arg(allow_hyphen_values = true)]
        query: String,
        /// Treat `query` as a raw CQL expression verbatim
        #[arg(long)]
        cql: bool,
        #[arg(short = 'r', long)]
        remote: bool,
        #[arg(short = 'n', long, default_value_t = 30)]
        limit: usize,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Open a Confluence page web URL
    Open { page_id: String },
    #[command(flatten)]
    Workflow(ConfluenceWorkflow),
}

#[derive(Subcommand, Debug)]
pub enum ConfluenceWorkflow {
    /// Move a page under a parent page
    Move {
        page_id: String,
        parent_id: String,
        /// Current page version required on Data Center
        #[arg(long)]
        prev_version: Option<i32>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Add global labels or remove one label by name
    Labels {
        page_id: String,
        #[arg(long, required_unless_present = "remove", conflicts_with = "remove")]
        add: Vec<String>,
        #[arg(long)]
        remove: Option<String>,
        #[arg(short = 'j', long)]
        json: bool,
    },
}
