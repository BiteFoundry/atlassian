use std::ops::Range;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::adf::{adf_heading_display_variants, markdown_to_adf, normalize_markdown_heading_text};

use super::{unique_match, BodyEdit, BodyEditError, TextRun};

pub(super) fn apply_adf_edit(edit: BodyEdit<'_>, mut original: Value) -> Result<Option<Value>> {
    if let BodyEdit::Full(md) = edit {
        return Ok(Some(markdown_to_adf(md)));
    }
    if matches!(edit, BodyEdit::Append(md) if md.trim().is_empty()) {
        return Ok(None);
    }
    if original.get("type").and_then(Value::as_str) != Some("doc")
        || !original.get("content").is_some_and(Value::is_array)
    {
        return Err(BodyEditError("the original body is not an ADF document").into());
    }
    match edit {
        BodyEdit::Append(md) => {
            let mut fragment = markdown_to_adf(md);
            let nodes = fragment["content"]
                .as_array_mut()
                .context("invalid ADF fragment")?;
            if nodes.is_empty() {
                return Ok(None);
            }
            original
                .get_mut("content")
                .and_then(Value::as_array_mut)
                .ok_or(BodyEditError("the original body is not an ADF document"))?
                .append(nodes);
        }
        BodyEdit::Replace(replace_edit) => {
            let mut runs = Vec::new();
            adf_text_runs(&original, &mut Vec::new(), &mut runs);
            let (path, range) = unique_match(&runs, &replace_edit.old_text)?;
            if replace_edit.old_text == replace_edit.new_text {
                return Ok(None);
            }
            let mut node = &mut original;
            for &index in path {
                node = node
                    .get_mut("content")
                    .and_then(Value::as_array_mut)
                    .and_then(|children| children.get_mut(index))
                    .ok_or(BodyEditError("matched ADF text node path is invalid"))?;
            }
            let mut text = node
                .get("text")
                .and_then(Value::as_str)
                .ok_or(BodyEditError("matched ADF node is missing text"))?
                .to_owned();
            text.replace_range(range, &replace_edit.new_text);
            if text.is_empty() {
                // An ADF text node must have a nonempty text value.
                let (&index, parents) = path
                    .split_last()
                    .ok_or(BodyEditError("matched ADF text node path is empty"))?;
                let mut parent = &mut original;
                for &parent_idx in parents {
                    parent = parent
                        .get_mut("content")
                        .and_then(Value::as_array_mut)
                        .and_then(|children| children.get_mut(parent_idx))
                        .ok_or(BodyEditError("matched ADF parent node path is invalid"))?;
                }
                let siblings = parent
                    .get_mut("content")
                    .and_then(Value::as_array_mut)
                    .ok_or(BodyEditError("matched ADF parent is missing content array"))?;
                if index >= siblings.len() {
                    return Err(
                        BodyEditError("matched ADF text node index is out of bounds").into(),
                    );
                }
                siblings.remove(index);
            } else {
                node["text"] = Value::String(text);
            }
        }
        BodyEdit::Section(section_edit) => {
            let content = original
                .get_mut("content")
                .and_then(Value::as_array_mut)
                .ok_or(BodyEditError("the original body is not an ADF document"))?;
            let target = section_body_range(content, &section_edit.heading)?;
            let mut fragment = markdown_to_adf(&section_edit.markdown);
            let replacement = fragment["content"]
                .as_array_mut()
                .context("invalid ADF fragment")?;
            let (container, range) = match target {
                SectionTarget::TopLevel(range) => (content, range),
                SectionTarget::LayoutColumn {
                    section_index,
                    column_index,
                    range,
                } => (
                    content
                        .get_mut(section_index)
                        .and_then(|section| section.get_mut("content"))
                        .and_then(Value::as_array_mut)
                        .and_then(|columns| columns.get_mut(column_index))
                        .and_then(|column| column.get_mut("content"))
                        .and_then(Value::as_array_mut)
                        .ok_or(BodyEditError(
                            "matched ADF layout column is missing content array",
                        ))?,
                    range,
                ),
            };
            if range.end > container.len() {
                return Err(BodyEditError("section range is out of bounds").into());
            }
            if container[range.clone()] == replacement[..] {
                return Ok(None);
            }
            container.splice(range, replacement.drain(..));
        }
        BodyEdit::Full(_) => unreachable!(),
    }
    Ok(Some(original))
}

pub(super) enum SectionTarget {
    TopLevel(Range<usize>),
    LayoutColumn {
        section_index: usize,
        column_index: usize,
        range: Range<usize>,
    },
}

fn heading_level(node: &Value) -> Option<u64> {
    (node["type"] == "heading")
        .then(|| node.pointer("/attrs/level").and_then(Value::as_u64))
        .flatten()
}

fn heading_matches(node: &Value, target_trimmed: &str, target_normalized: &str) -> bool {
    let Some((plain, markdown)) = adf_heading_display_variants(node) else {
        return false;
    };
    plain == target_trimmed || markdown == target_trimmed || plain == target_normalized
}

/// True for a `layoutSection` with a column that directly holds a heading of `level` or above.
///
/// Such a layout starts sibling sections (`section_body_range` resolves those headings), so it
/// is not part of the section before it.
fn layout_contains_heading_at_or_above(node: &Value, level: u64) -> bool {
    node["type"] == "layoutSection"
        && node["content"].as_array().is_some_and(|columns| {
            columns.iter().any(|column| {
                column["type"] == "layoutColumn"
                    && column["content"].as_array().is_some_and(|children| {
                        children
                            .iter()
                            .any(|child| heading_level(child).is_some_and(|next| next <= level))
                    })
            })
        })
}

fn section_range_in_container(content: &[Value], heading_index: usize, level: u64) -> Range<usize> {
    let start = heading_index + 1;
    let end = content[start..]
        .iter()
        .position(|node| {
            heading_level(node).is_some_and(|next| next <= level)
                || layout_contains_heading_at_or_above(node, level)
        })
        .map_or(content.len(), |next| start + next);
    start..end
}

pub(super) fn section_body_range(content: &[Value], heading: &str) -> Result<SectionTarget> {
    let target_trimmed = heading.trim();
    let target_normalized = normalize_markdown_heading_text(target_trimmed);
    let mut matched: Option<SectionTarget> = None;
    let mut record = |candidate: SectionTarget| -> Result<()> {
        if matched.is_some() {
            return Err(BodyEditError("heading matches more than one section").into());
        }
        matched = Some(candidate);
        Ok(())
    };

    for (index, node) in content.iter().enumerate() {
        if let Some(level) = heading_level(node) {
            if heading_matches(node, target_trimmed, &target_normalized) {
                record(SectionTarget::TopLevel(section_range_in_container(
                    content, index, level,
                )))?;
            }
        } else if node["type"] == "layoutSection" {
            if let Some(columns) = node["content"].as_array() {
                for (column_index, column) in columns.iter().enumerate() {
                    if column["type"] != "layoutColumn" {
                        continue;
                    }
                    let Some(column_content) = column["content"].as_array() else {
                        continue;
                    };
                    for (node_index, child) in column_content.iter().enumerate() {
                        if let Some(level) = heading_level(child) {
                            if heading_matches(child, target_trimmed, &target_normalized) {
                                record(SectionTarget::LayoutColumn {
                                    section_index: index,
                                    column_index,
                                    range: section_range_in_container(
                                        column_content,
                                        node_index,
                                        level,
                                    ),
                                })?;
                            }
                        }
                    }
                }
            }
        }
    }

    matched.ok_or_else(|| BodyEditError("heading was not found").into())
}

fn adf_text_runs(node: &Value, path: &mut Vec<usize>, runs: &mut Vec<TextRun<Vec<usize>>>) {
    if node["type"] == "codeBlock" {
        return;
    }
    let Some(children) = node["content"].as_array() else {
        return;
    };
    let mut run = TextRun::default();
    for (index, child) in children.iter().enumerate() {
        path.push(index);
        if let Some(text) = child["text"].as_str().filter(|_| child["type"] == "text") {
            run.push(text, path.clone());
        } else {
            if !run.text.is_empty() {
                runs.push(std::mem::take(&mut run));
            }
            adf_text_runs(child, path, runs);
        }
        path.pop();
    }
    if !run.text.is_empty() {
        runs.push(run);
    }
}
