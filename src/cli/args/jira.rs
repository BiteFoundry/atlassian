//! Jira CLI subcommand and workflow argument definitions.

use std::path::PathBuf;

use clap::Subcommand;

use super::EditBodyArgs;

#[derive(Subcommand, Debug)]
pub enum JiraSubcommand {
    /// List Jira projects
    Projects {
        #[arg(short = 'r', long)]
        refresh: bool,
        /// Maximum number of projects to return (default: 50 for --json, all for text)
        #[arg(short = 'n', long)]
        limit: Option<usize>,
        /// Pagination offset cursor from next_cursor
        #[arg(long)]
        cursor: Option<String>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// List Jira Agile boards
    Boards {
        #[arg(short = 'p', long)]
        project: Option<String>,
        #[arg(short = 'r', long)]
        refresh: bool,
        /// Maximum number of boards to return (default: 50 for --json, all for text)
        #[arg(short = 'n', long)]
        limit: Option<usize>,
        /// Pagination offset cursor from next_cursor
        #[arg(long)]
        cursor: Option<String>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// List active and future sprints for a board
    Sprints {
        board_id: i64,
        /// Maximum number of sprints to return (up to 50 per live call)
        #[arg(short = 'n', long, default_value_t = 50)]
        limit: usize,
        /// Pagination offset cursor from next_cursor
        #[arg(long)]
        cursor: Option<String>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Render a Kanban board by columns
    Board {
        board_id: Option<i64>,
        #[arg(long)]
        sprint: Option<i64>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// List Jira issues
    #[command(visible_alias = "ls")]
    Issues {
        #[arg(short = 'p', long)]
        project: Option<String>,
        #[arg(long)]
        jql: Option<String>,
        #[arg(short = 'm', long)]
        mine: bool,
        #[arg(short = 's', long)]
        status: Option<String>,
        #[arg(short = 'n', long, default_value_t = 50)]
        limit: usize,
        /// Cloud pagination token from next_page_token
        #[arg(long = "page-token", conflicts_with_all = ["start_at", "offline"])]
        page_token: Option<String>,
        /// Data Center 0-based pagination offset from next_start_at
        #[arg(long = "start-at", conflicts_with = "offline")]
        start_at: Option<usize>,
        #[arg(short = 'o', long)]
        offline: bool,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// View Jira issue details
    #[command(visible_aliases = ["read", "cat"])]
    View {
        key: String,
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
        /// Comma-separated omitted standard fields, customfield_<id>, or custom field display names
        #[arg(
            long = "fields",
            value_delimiter = ',',
            requires = "json",
            conflicts_with = "full"
        )]
        fields: Vec<String>,
    },
    /// Create a new Jira issue
    #[command(visible_alias = "new")]
    Create {
        /// Issue summary (shorthand for --summary)
        #[arg(
            value_name = "SUMMARY",
            allow_hyphen_values = true,
            conflicts_with = "summary",
            required_unless_present = "summary"
        )]
        summary_pos: Option<String>,
        /// Project key (default: config default_project)
        #[arg(short = 'p', long)]
        project: Option<String>,
        #[arg(short = 't', long = "type", default_value = "Task")]
        issue_type: String,
        #[arg(short = 's', long, allow_hyphen_values = true)]
        summary: Option<String>,
        #[arg(short = 'b', long, allow_hyphen_values = true)]
        body: Option<String>,
        #[arg(long = "body-file")]
        body_file: Option<PathBuf>,
        #[arg(short = 'P', long)]
        priority: Option<String>,
        /// Account ID, "me", or a display name / email (resolved when the ID is rejected)
        #[arg(short = 'a', long)]
        assignee: Option<String>,
        /// Label to set (repeat for several)
        #[arg(short = 'l', long = "label")]
        label: Vec<String>,
        /// Parent issue key
        #[arg(long)]
        parent: Option<String>,
        #[arg(short = 'j', long)]
        json: bool,
        /// Return the full structure: native body, blocks, comments, attachments
        #[arg(short = 'f', long, requires = "json")]
        full: bool,
    },
    /// Edit a Jira issue
    #[command(visible_alias = "e")]
    Edit {
        key: String,
        #[arg(short = 's', long, allow_hyphen_values = true)]
        summary: Option<String>,
        #[command(flatten)]
        body: EditBodyArgs,
        #[arg(short = 'P', long)]
        priority: Option<String>,
        /// Account ID, "me", "none" (unassign), or a display name / email (resolved when the ID is rejected)
        #[arg(short = 'a', long)]
        assignee: Option<String>,
        /// Replace all labels with the given set (repeat for several)
        #[arg(short = 'l', long = "label")]
        label: Option<Vec<String>>,
        #[arg(short = 'j', long)]
        json: bool,
        /// Return the full structure: native body, blocks, comments, attachments
        #[arg(short = 'f', long, requires = "json")]
        full: bool,
    },
    /// Transition a Jira issue status
    #[command(visible_aliases = ["move", "mv"])]
    Transition {
        key: String,
        status: Option<String>,
        #[arg(short = 'c', long, allow_hyphen_values = true)]
        comment: Option<String>,
        /// Read the transition comment Markdown from a file (`-` reads stdin)
        #[arg(long = "comment-file", value_name = "PATH", conflicts_with = "comment")]
        comment_file: Option<PathBuf>,
        #[arg(short = 'l', long)]
        list: bool,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Assign or unassign a Jira issue
    #[command(visible_alias = "as")]
    Assign {
        key: String,
        /// Account ID, "me", or a display name / email (shorthand for --to)
        #[arg(value_name = "ASSIGNEE", conflicts_with_all = ["to", "unassign"])]
        assignee_pos: Option<String>,
        /// Account ID, "me", or a display name / email (resolved when the ID is rejected)
        #[arg(short = 't', long)]
        to: Option<String>,
        #[arg(short = 'u', long)]
        unassign: bool,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Add a comment to a Jira issue
    #[command(visible_alias = "c")]
    Comment {
        key: String,
        #[arg(allow_hyphen_values = true, required_unless_present = "body_file")]
        body: Option<String>,
        /// Read the comment Markdown from a file (`-` reads stdin)
        #[arg(long = "body-file", value_name = "PATH", conflicts_with = "body")]
        body_file: Option<PathBuf>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Attach a file to a Jira issue
    Attach {
        key: String,
        file: PathBuf,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Download attachments from a Jira issue
    #[command(visible_alias = "dl")]
    Download {
        key: String,
        #[arg(long = "attachment-id")]
        attachment_id: Option<String>,
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Delete a Jira issue
    Delete {
        key: String,
        #[arg(short = 'y', long)]
        yes: bool,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Search Jira issues (for custom raw JQL, pass `--jql`, e.g. `confluence jira search 'customField = "foo"' --jql`)
    #[command(visible_alias = "q")]
    Search {
        #[arg(allow_hyphen_values = true)]
        query: String,
        /// Treat `query` as a raw JQL expression verbatim
        #[arg(long)]
        jql: bool,
        #[arg(short = 'r', long)]
        remote: bool,
        #[arg(short = 'n', long, default_value_t = 30)]
        limit: usize,
        /// Cloud pagination token from next_page_token (requires --remote or --jql)
        #[arg(long = "page-token", conflicts_with = "start_at")]
        page_token: Option<String>,
        /// Data Center 0-based pagination offset from next_start_at (requires --remote or --jql)
        #[arg(long = "start-at")]
        start_at: Option<usize>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Open a Jira issue web URL
    Open { key: String },
    #[command(flatten)]
    Workflow(JiraWorkflow),
}

#[derive(Subcommand, Debug)]
pub enum JiraWorkflow {
    /// Set a Cloud parent or assign an eligible Data Center issue to an epic
    Parent {
        key: String,
        parent_key: String,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Update explicit custom field IDs with native JSON values
    CustomFields {
        key: String,
        /// JSON object mapping customfield_<digits> to Jira API values
        #[arg(
            long,
            required_unless_present = "fields_file",
            conflicts_with = "fields_file"
        )]
        fields_json: Option<String>,
        /// Read the JSON object from a UTF-8 file
        #[arg(long)]
        fields_file: Option<PathBuf>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Create a Jira link using its named type and explicit link ends
    Link {
        inward_key: String,
        outward_key: String,
        #[arg(short = 't', long = "type")]
        link_type: String,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Move 1 to 50 existing issues to an open or active sprint
    MoveToSprint {
        sprint_id: i64,
        #[arg(required = true, num_args = 1..=50)]
        keys: Vec<String>,
        #[arg(short = 'j', long)]
        json: bool,
    },
    /// Record positive seconds while keeping the remaining estimate
    LogWork {
        key: String,
        #[arg(long)]
        seconds: i32,
        /// RFC 3339 start time with a timezone
        #[arg(long)]
        started: Option<String>,
        /// Markdown worklog comment
        #[arg(short = 'c', long, allow_hyphen_values = true)]
        comment: Option<String>,
        /// Read the worklog comment Markdown from a file (`-` reads stdin)
        #[arg(long = "comment-file", value_name = "PATH", conflicts_with = "comment")]
        comment_file: Option<PathBuf>,
        #[arg(short = 'j', long)]
        json: bool,
    },
}
