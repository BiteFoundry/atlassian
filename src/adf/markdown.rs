use bitefoundry_html::pulldown_cmark::{
    BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
    TextMergeStream,
};

use crate::models::{DocBlock, InlineNode, InlineStyle, PanelKind, TaskItem};

use super::{markdown_html::flatten_task_item_inlines, refs::split_text_with_issue_refs};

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

    fn push_event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    self.inline_target = Some(InlineTarget::Paragraph {
                        spans: Vec::new(),
                        only_image: None,
                        saw_non_image: false,
                    });
                }
                Tag::Heading { level, .. } => {
                    let lvl = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    self.inline_target = Some(InlineTarget::Heading {
                        level: lvl,
                        spans: Vec::new(),
                    });
                }
                Tag::BlockQuote(kind_opt) => {
                    self.flush_list_item_tight_inlines();
                    let panel_meta = kind_opt.map(|k| {
                        let pk = match k {
                            BlockQuoteKind::Note | BlockQuoteKind::Important => PanelKind::Note,
                            BlockQuoteKind::Tip => PanelKind::Success,
                            BlockQuoteKind::Warning => PanelKind::Warning,
                            BlockQuoteKind::Caution => PanelKind::Error,
                        };
                        (pk, None)
                    });
                    self.stack.push(MdContainer::Blockquote {
                        checked_callout: panel_meta.is_some(),
                        panel_meta,
                        blocks: Vec::new(),
                    });
                }
                Tag::CodeBlock(kind) => {
                    self.flush_list_item_tight_inlines();
                    let language = match kind {
                        CodeBlockKind::Fenced(info) => info
                            .split_whitespace()
                            .next()
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string),
                        CodeBlockKind::Indented => None,
                    };
                    self.code_block = Some(MdCodeBlock {
                        language,
                        code: String::new(),
                    });
                }
                Tag::HtmlBlock => {
                    self.flush_list_item_tight_inlines();
                    self.html_block = Some(String::new());
                }
                Tag::List(start) => {
                    self.flush_list_item_tight_inlines();
                    self.stack.push(MdContainer::List {
                        start: start.map(|n| (n as usize).max(1)),
                        items: Vec::new(),
                    });
                }
                Tag::Item => {
                    self.stack.push(MdContainer::ListItem {
                        task_checked: None,
                        blocks: Vec::new(),
                        tight_inlines: Vec::new(),
                    });
                }
                Tag::Table(_) => {
                    self.flush_list_item_tight_inlines();
                    self.stack.push(MdContainer::Table {
                        headers: Vec::new(),
                        rows: Vec::new(),
                        cur_row: Vec::new(),
                        in_head: false,
                    });
                }
                Tag::TableHead => {
                    if let Some(MdContainer::Table {
                        cur_row, in_head, ..
                    }) = self.stack.last_mut()
                    {
                        cur_row.clear();
                        *in_head = true;
                    }
                }
                Tag::TableRow => {
                    if let Some(MdContainer::Table { cur_row, .. }) = self.stack.last_mut() {
                        cur_row.clear();
                    }
                }
                Tag::TableCell => {
                    self.inline_target = Some(InlineTarget::TableCell { spans: Vec::new() });
                }
                Tag::Emphasis => self.italic_depth += 1,
                Tag::Strong => self.bold_depth += 1,
                Tag::Strikethrough => self.strike_depth += 1,
                Tag::Link { dest_url, .. } => {
                    self.link_stack.push(dest_url.into_string());
                }
                Tag::Image { dest_url, .. } => {
                    self.image_capture = Some(MdImageCapture {
                        dest_url: dest_url.into_string(),
                        alt: String::new(),
                    });
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => {
                    self.try_consume_blockquote_callout_header();
                    if let Some(InlineTarget::Paragraph {
                        spans,
                        only_image,
                        saw_non_image,
                    }) = self.inline_target.take()
                    {
                        if let (Some((alt_label, target)), false) = (only_image, saw_non_image) {
                            let is_external =
                                target.starts_with("http://") || target.starts_with("https://");
                            let alt = if alt_label.is_empty() || alt_label == target {
                                None
                            } else {
                                Some(alt_label)
                            };
                            self.push_block(DocBlock::Media {
                                id_or_filename: target.clone(),
                                alt,
                                url: is_external.then_some(target),
                            });
                        } else if !spans.is_empty() {
                            self.push_block(DocBlock::Paragraph { spans });
                        }
                    }
                }
                TagEnd::Heading(_) => {
                    if let Some(InlineTarget::Heading { level, spans }) = self.inline_target.take()
                    {
                        self.push_block(DocBlock::Heading { level, spans });
                    }
                }
                TagEnd::BlockQuote(_) => {
                    if let Some(MdContainer::Blockquote {
                        panel_meta, blocks, ..
                    }) = self.stack.pop()
                    {
                        match panel_meta {
                            Some((kind, title)) => {
                                self.push_block(DocBlock::Panel {
                                    kind,
                                    title,
                                    blocks,
                                });
                            }
                            None => {
                                self.push_block(DocBlock::Blockquote { blocks });
                            }
                        }
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some(cb) = self.code_block.take() {
                        let code = cb
                            .code
                            .strip_suffix("\r\n")
                            .or_else(|| cb.code.strip_suffix('\n'))
                            .unwrap_or(&cb.code)
                            .to_string();
                        self.push_block(DocBlock::CodeBlock {
                            language: cb.language,
                            code,
                        });
                    }
                }
                TagEnd::HtmlBlock => {
                    if let Some(raw) = self.html_block.take() {
                        self.handle_html_block(&raw);
                    }
                }
                TagEnd::Item => {
                    if let Some(MdContainer::ListItem {
                        task_checked,
                        mut blocks,
                        tight_inlines,
                    }) = self.stack.pop()
                    {
                        if !tight_inlines.is_empty() {
                            blocks.push(DocBlock::Paragraph {
                                spans: tight_inlines,
                            });
                        }
                        if let Some(MdContainer::List { items, .. }) = self.stack.last_mut() {
                            items.push(MdListItem {
                                task_checked,
                                blocks,
                            });
                        }
                    }
                }
                TagEnd::List(_) => {
                    if let Some(MdContainer::List { start, items }) = self.stack.pop() {
                        if start.is_none()
                            && !items.is_empty()
                            && items.iter().all(|it| it.task_checked.is_some())
                        {
                            let task_items = items
                                .into_iter()
                                .map(|it| TaskItem {
                                    checked: it.task_checked.unwrap_or(false),
                                    content: flatten_task_item_inlines(it.blocks),
                                })
                                .collect();
                            self.push_block(DocBlock::TaskList { items: task_items });
                        } else if let Some(s) = start {
                            self.push_block(DocBlock::OrderedList {
                                start: s,
                                items: items.into_iter().map(|it| it.blocks).collect(),
                            });
                        } else {
                            self.push_block(DocBlock::BulletList {
                                items: items.into_iter().map(|it| it.blocks).collect(),
                            });
                        }
                    }
                }
                TagEnd::TableCell => {
                    if let Some(InlineTarget::TableCell { spans }) = self.inline_target.take() {
                        if let Some(MdContainer::Table { cur_row, .. }) = self.stack.last_mut() {
                            cur_row.push(spans);
                        }
                    }
                }
                TagEnd::TableHead => {
                    if let Some(MdContainer::Table {
                        headers,
                        cur_row,
                        in_head,
                        ..
                    }) = self.stack.last_mut()
                    {
                        if !cur_row.is_empty() {
                            *headers = std::mem::take(cur_row);
                        }
                        *in_head = false;
                    }
                }
                TagEnd::TableRow => {
                    if let Some(MdContainer::Table {
                        headers,
                        rows,
                        cur_row,
                        in_head,
                    }) = self.stack.last_mut()
                    {
                        let row = std::mem::take(cur_row);
                        if !row.is_empty() {
                            if *in_head {
                                *headers = row;
                            } else {
                                rows.push(row);
                            }
                        }
                    }
                }
                TagEnd::Table => {
                    if let Some(MdContainer::Table { headers, rows, .. }) = self.stack.pop() {
                        self.push_block(DocBlock::Table { headers, rows });
                    }
                }
                TagEnd::Emphasis => self.italic_depth = self.italic_depth.saturating_sub(1),
                TagEnd::Strong => self.bold_depth = self.bold_depth.saturating_sub(1),
                TagEnd::Strikethrough => self.strike_depth = self.strike_depth.saturating_sub(1),
                TagEnd::Link => {
                    self.link_stack.pop();
                }
                TagEnd::Image => {
                    if let Some(img) = self.image_capture.take() {
                        let target = img.dest_url.trim().to_string();
                        let label = img.alt.trim().to_string();
                        let base_style = self.current_style();
                        if let Some(InlineTarget::Paragraph {
                            spans,
                            only_image,
                            saw_non_image,
                        }) = self.inline_target.as_mut()
                        {
                            if !*saw_non_image && only_image.is_none() && spans.is_empty() {
                                *only_image = Some((label, target));
                                return;
                            }
                            if let Some((prev_alt, prev_url)) = only_image.take() {
                                *saw_non_image = true;
                                spans.push(InlineNode::Text {
                                    text: if prev_alt.is_empty() {
                                        prev_url.clone()
                                    } else {
                                        prev_alt
                                    },
                                    style: InlineStyle {
                                        link_url: (!prev_url.is_empty()).then_some(prev_url),
                                        ..base_style.clone()
                                    },
                                });
                            }
                        }
                        self.push_inline_node(InlineNode::Text {
                            text: if label.is_empty() {
                                target.clone()
                            } else {
                                label
                            },
                            style: InlineStyle {
                                link_url: (!target.is_empty()).then_some(target),
                                ..base_style
                            },
                        });
                    }
                }
                _ => {}
            },
            Event::Text(text) => self.push_text(&text),
            Event::Code(code) => {
                if let Some(ref mut img) = self.image_capture {
                    img.alt.push_str(&code);
                } else {
                    let mut style = self.current_style();
                    style.code = true;
                    self.push_inline_node(InlineNode::Text {
                        text: code.into_string(),
                        style,
                    });
                }
            }
            Event::Html(html) => {
                if let Some(ref mut buf) = self.html_block {
                    buf.push_str(&html);
                } else {
                    self.handle_html_block(&html);
                }
            }
            Event::InlineHtml(html) => self.handle_inline_html(&html),
            Event::SoftBreak => {
                if self.try_consume_blockquote_callout_header() {
                    return;
                }
                if let Some(ref mut cb) = self.code_block {
                    cb.code.push('\n');
                } else if let Some(ref mut img) = self.image_capture {
                    img.alt.push(' ');
                } else {
                    self.push_inline_node(InlineNode::Text {
                        text: " ".to_string(),
                        style: self.current_style(),
                    });
                }
            }
            Event::HardBreak => {
                if self.try_consume_blockquote_callout_header() {
                    return;
                }
                self.push_inline_node(InlineNode::HardBreak);
            }
            Event::Rule => self.push_block(DocBlock::Rule),
            Event::TaskListMarker(checked) => {
                if let Some(MdContainer::ListItem { task_checked, .. }) = self.stack.last_mut() {
                    *task_checked = Some(checked);
                }
            }
            _ => {}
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
