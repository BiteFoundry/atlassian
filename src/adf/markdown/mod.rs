mod events;

use bitefoundry_html::pulldown_cmark::{Options, Parser, TextMergeStream};

use crate::models::{DocBlock, InlineNode, InlineStyle, PanelKind};

use super::refs::split_text_with_issue_refs;

/// Parses GitHub-Flavored Markdown into `Vec<DocBlock>` using `bitefoundry_html::pulldown_cmark`.
pub fn parse_markdown(markdown: &str) -> Vec<DocBlock> {
    if markdown.trim().is_empty() {
        return Vec::new();
    }
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_GFM;
    let mut builder = MdAstBuilder::default();
    for event in TextMergeStream::new(Parser::new_ext(markdown, options)) {
        builder.push_event(event);
    }
    builder.finish()
}

pub(super) fn parse_md_inlines(input: &str) -> Vec<InlineNode> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let single_line = trimmed.replace('\r', "").replace('\n', " ");
    let wrapped = format!("# {single_line}");
    let blocks = parse_markdown(&wrapped);
    match blocks.into_iter().next() {
        Some(DocBlock::Heading { spans, .. } | DocBlock::Paragraph { spans }) => spans,
        _ => Vec::new(),
    }
}

pub(super) enum MdContainer {
    Root(Vec<DocBlock>),
    Blockquote {
        panel_meta: Option<(PanelKind, Option<String>)>,
        checked_callout: bool,
        blocks: Vec<DocBlock>,
    },
    Expand {
        title: String,
        blocks: Vec<DocBlock>,
    },
    List {
        start: Option<usize>,
        items: Vec<MdListItem>,
    },
    ListItem {
        task_checked: Option<bool>,
        blocks: Vec<DocBlock>,
        tight_inlines: Vec<InlineNode>,
    },
    Table {
        headers: Vec<Vec<InlineNode>>,
        rows: Vec<Vec<Vec<InlineNode>>>,
        cur_row: Vec<Vec<InlineNode>>,
        in_head: bool,
    },
}

pub(super) struct MdListItem {
    task_checked: Option<bool>,
    blocks: Vec<DocBlock>,
}

pub(super) enum InlineTarget {
    Paragraph {
        spans: Vec<InlineNode>,
        only_image: Option<(String, String)>,
        saw_non_image: bool,
    },
    Heading {
        level: u8,
        spans: Vec<InlineNode>,
    },
    TableCell {
        spans: Vec<InlineNode>,
    },
}

pub(super) struct MdCodeBlock {
    language: Option<String>,
    code: String,
}

pub(super) struct MdImageCapture {
    dest_url: String,
    alt: String,
}

pub(super) struct MdAstBuilder {
    pub(super) stack: Vec<MdContainer>,
    pub(super) inline_target: Option<InlineTarget>,
    pub(super) code_block: Option<MdCodeBlock>,
    html_block: Option<String>,
    pub(super) image_capture: Option<MdImageCapture>,
    pub(super) bold_depth: usize,
    pub(super) italic_depth: usize,
    pub(super) strike_depth: usize,
    pub(super) underline_depth: usize,
    pub(super) code_depth: usize,
    pub(super) link_stack: Vec<String>,
}

impl Default for MdAstBuilder {
    fn default() -> Self {
        Self {
            stack: vec![MdContainer::Root(Vec::new())],
            inline_target: None,
            code_block: None,
            html_block: None,
            image_capture: None,
            bold_depth: 0,
            italic_depth: 0,
            strike_depth: 0,
            underline_depth: 0,
            code_depth: 0,
            link_stack: Vec::new(),
        }
    }
}

impl MdAstBuilder {
    pub(super) fn current_style(&self) -> InlineStyle {
        InlineStyle {
            bold: self.bold_depth > 0,
            italic: self.italic_depth > 0,
            strike: self.strike_depth > 0,
            underline: self.underline_depth > 0,
            code: self.code_depth > 0,
            link_url: self.link_stack.last().cloned(),
        }
    }

    pub(super) fn flush_list_item_tight_inlines(&mut self) {
        if let Some(MdContainer::ListItem {
            blocks,
            tight_inlines,
            ..
        }) = self.stack.last_mut()
        {
            if !tight_inlines.is_empty() {
                let spans = std::mem::take(tight_inlines);
                blocks.push(DocBlock::Paragraph { spans });
            }
        }
    }

    pub(super) fn push_block(&mut self, block: DocBlock) {
        self.flush_list_item_tight_inlines();
        match self.stack.last_mut() {
            Some(MdContainer::Root(blocks))
            | Some(MdContainer::Blockquote { blocks, .. })
            | Some(MdContainer::Expand { blocks, .. })
            | Some(MdContainer::ListItem { blocks, .. }) => blocks.push(block),
            _ => {
                if let Some(MdContainer::Root(blocks)) = self.stack.first_mut() {
                    blocks.push(block);
                }
            }
        }
    }

    pub(super) fn push_inline_node(&mut self, node: InlineNode) {
        if let Some(ref mut img) = self.image_capture {
            if let InlineNode::Text { text, .. } = node {
                img.alt.push_str(&text);
            }
            return;
        }
        match self.inline_target.as_mut() {
            Some(InlineTarget::Paragraph {
                spans,
                saw_non_image,
                ..
            }) => {
                *saw_non_image = true;
                spans.push(node);
            }
            Some(InlineTarget::Heading { spans, .. }) | Some(InlineTarget::TableCell { spans }) => {
                spans.push(node);
            }
            None => {
                if let Some(MdContainer::ListItem { tight_inlines, .. }) = self.stack.last_mut() {
                    tight_inlines.push(node);
                }
            }
        }
    }

    pub(super) fn push_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(ref mut cb) = self.code_block {
            cb.code.push_str(text);
            return;
        }
        if let Some(ref mut img) = self.image_capture {
            img.alt.push_str(text);
            return;
        }
        let style = self.current_style();
        let nodes = split_text_with_issue_refs(text, &style);
        for node in nodes {
            self.push_inline_node(node);
        }
    }

    fn finish(mut self) -> Vec<DocBlock> {
        while self.stack.len() > 1 {
            match self.stack.pop() {
                Some(MdContainer::Expand { title, blocks }) => {
                    self.push_block(DocBlock::Expand { title, blocks });
                }
                Some(MdContainer::Blockquote {
                    panel_meta, blocks, ..
                }) => match panel_meta {
                    Some((kind, title)) => self.push_block(DocBlock::Panel {
                        kind,
                        title,
                        blocks,
                    }),
                    None => self.push_block(DocBlock::Blockquote { blocks }),
                },
                _ => {}
            }
        }
        match self.stack.pop() {
            Some(MdContainer::Root(blocks)) => blocks,
            _ => Vec::new(),
        }
    }
}
