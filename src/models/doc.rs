use serde::{Deserialize, Serialize};

use super::StatusCategory;

// ============================================================================
// Unified Rich Document AST (`DocBlock` — ADF JSON / Storage XHTML / Wiki Markup)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub underline: bool,
    pub code: bool,
    pub link_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InlineNode {
    Text {
        text: String,
        #[serde(default)]
        style: InlineStyle,
    },
    Mention {
        id: String,
        display: String,
    },
    StatusLozenge {
        text: String,
        category: StatusCategory,
    },
    IssueRef {
        key: String,
    },
    PageRef {
        page_id: String,
        title: String,
    },
    Emoji {
        text: String,
    },
    HardBreak,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PanelKind {
    #[default]
    Info,
    Note,
    Warning,
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TaskItem {
    pub checked: bool,
    pub content: Vec<InlineNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "block", rename_all = "snake_case")]
pub enum DocBlock {
    Paragraph {
        spans: Vec<InlineNode>,
    },
    Heading {
        level: u8,
        spans: Vec<InlineNode>,
    },
    BulletList {
        items: Vec<Vec<DocBlock>>,
    },
    OrderedList {
        start: usize,
        items: Vec<Vec<DocBlock>>,
    },
    TaskList {
        items: Vec<TaskItem>,
    },
    CodeBlock {
        language: Option<String>,
        code: String,
    },
    Blockquote {
        blocks: Vec<DocBlock>,
    },
    Panel {
        kind: PanelKind,
        title: Option<String>,
        blocks: Vec<DocBlock>,
    },
    Expand {
        title: String,
        blocks: Vec<DocBlock>,
    },
    Table {
        headers: Vec<Vec<InlineNode>>,
        rows: Vec<Vec<Vec<InlineNode>>>,
    },
    Media {
        id_or_filename: String,
        alt: Option<String>,
        url: Option<String>,
    },
    Rule,
}
