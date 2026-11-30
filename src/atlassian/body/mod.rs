//! Partial edits of native Atlassian bodies.

mod adf;
mod storage;
#[cfg(test)]
mod tests;
mod wiki;

use std::ops::Range;

use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use thiserror::Error;

use crate::adf::{markdown_to_jira_wiki, markdown_to_storage_xhtml};

#[derive(Debug, Error)]
#[error("{0}")]
pub(crate) struct BodyEditError(pub(crate) &'static str);

pub(crate) fn same_markdown(left: &str, right: &str) -> bool {
    left.replace("\r\n", "\n").trim_end_matches('\n')
        == right.replace("\r\n", "\n").trim_end_matches('\n')
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextReplacement {
    pub(crate) old_text: String,
    pub(crate) new_text: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SectionReplacement {
    pub(crate) heading: String,
    pub(crate) markdown: String,
}

#[derive(Clone, Copy)]
pub(crate) enum BodyEdit<'a> {
    Full(&'a str),
    Append(&'a str),
    Replace(&'a TextReplacement),
    Section(&'a SectionReplacement),
}

impl<'a> BodyEdit<'a> {
    pub(crate) fn from_inputs(
        full: Option<&'a str>,
        append: Option<&'a str>,
        replace: Option<&'a TextReplacement>,
        section: Option<&'a SectionReplacement>,
    ) -> Result<Option<Self>, BodyEditError> {
        match (full, append, replace, section) {
            (None, None, None, None) => Ok(None),
            (Some(text), None, None, None) => Ok(Some(Self::Full(text))),
            (None, Some(text), None, None) => Ok(Some(Self::Append(text))),
            (None, None, Some(edit), None) if edit.old_text.trim().is_empty() => {
                Err(BodyEditError("old_text must contain non-whitespace text"))
            }
            (None, None, Some(edit), None) => Ok(Some(Self::Replace(edit))),
            (None, None, None, Some(edit)) if edit.heading.trim().is_empty() => {
                Err(BodyEditError("heading must contain non-whitespace text"))
            }
            (None, None, None, Some(edit)) => Ok(Some(Self::Section(edit))),
            _ => Err(BodyEditError(
                "specify one body operation: full replacement, append, text replacement, or section replacement",
            )),
        }
    }

    pub(crate) fn adf(self, original: Value) -> Result<Option<Value>> {
        adf::apply_adf_edit(self, original)
    }

    pub(crate) fn storage(self, original: &str) -> Result<Option<String>> {
        match self {
            Self::Full(md) => Ok(Some(markdown_to_storage_xhtml(md))),
            Self::Append(md) => {
                let fragment = markdown_to_storage_xhtml(md);
                Ok((!fragment.trim().is_empty()).then(|| format!("{original}{fragment}")))
            }
            Self::Replace(edit) => storage::replace_storage_text(original, edit),
            Self::Section(_) => Err(BodyEditError(
                "section replacement requires a Confluence Cloud ADF page",
            )
            .into()),
        }
    }

    pub(crate) fn wiki(self, original: &str) -> Result<Option<String>> {
        match self {
            Self::Full(md) => Ok(Some(markdown_to_jira_wiki(md))),
            Self::Append(md) => {
                let fragment = markdown_to_jira_wiki(md);
                let separator = if original.is_empty() || original.ends_with("\n\n") {
                    ""
                } else if original.ends_with('\n') {
                    "\n"
                } else {
                    "\n\n"
                };
                Ok((!fragment.trim().is_empty())
                    .then(|| format!("{original}{separator}{fragment}")))
            }
            Self::Replace(edit) => wiki::replace_wiki_text(original, edit),
            Self::Section(_) => Err(BodyEditError(
                "section replacement requires a Confluence Cloud ADF page",
            )
            .into()),
        }
    }
}

/// Return the contiguous portion of the native body replaced by a write.
pub(crate) fn body_change(representation: &str, before: &Value, after: &Value) -> Value {
    let same_adf_attributes = representation == "atlas_doc_format"
        && before
            .as_object()
            .zip(after.as_object())
            .is_some_and(|(a, b)| {
                a.iter()
                    .filter(|(key, _)| *key != "content")
                    .eq(b.iter().filter(|(key, _)| *key != "content"))
            });
    match (
        before["content"].as_array(),
        after["content"].as_array(),
        before.as_str(),
        after.as_str(),
    ) {
        (Some(before), Some(after), _, _) if same_adf_attributes => {
            let start = before.iter().zip(after).take_while(|(a, b)| a == b).count();
            let unchanged_end = before[start..]
                .iter()
                .rev()
                .zip(after[start..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            json!({
                "representation": representation,
                "start": start,
                "before": before[start..before.len() - unchanged_end],
                "after": after[start..after.len() - unchanged_end],
            })
        }
        (_, _, Some(before), Some(after)) => {
            let start: usize = before
                .chars()
                .zip(after.chars())
                .take_while(|(a, b)| a == b)
                .map(|(character, _)| character.len_utf8())
                .sum();
            let unchanged_end: usize = before[start..]
                .chars()
                .rev()
                .zip(after[start..].chars().rev())
                .take_while(|(a, b)| a == b)
                .map(|(character, _)| character.len_utf8())
                .sum();
            json!({
                "representation": representation,
                "start": start,
                "before": &before[start..before.len() - unchanged_end],
                "after": &after[start..after.len() - unchanged_end],
            })
        }
        _ => json!({ "representation": representation, "before": before, "after": after }),
    }
}

#[derive(Default)]
pub(super) struct TextRun<T> {
    pub(super) text: String,
    pub(super) segments: Vec<(Range<usize>, T)>,
}

impl<T> TextRun<T> {
    pub(super) fn push(&mut self, text: &str, source: T) {
        let start = self.text.len();
        self.text.push_str(text);
        self.segments.push((start..self.text.len(), source));
    }
}

/// Locate a single occurrence, including overlapping matches, within one source text node.
pub(super) fn unique_match<'a, T>(
    runs: &'a [TextRun<T>],
    needle: &str,
) -> Result<(&'a T, Range<usize>)> {
    let first_char_len = needle
        .chars()
        .next()
        .ok_or(BodyEditError("old_text must contain non-whitespace text"))?
        .len_utf8();
    let mut found = None;
    for run in runs {
        if let Some(start) = run.text.find(needle) {
            let next = start + first_char_len;
            if found.is_some() || run.text[next..].contains(needle) {
                return Err(BodyEditError("old_text matches more than one occurrence").into());
            }
            found = Some((run, start..start + needle.len()));
        }
    }
    let (run, target) = found.ok_or(BodyEditError("old_text was not found in body text"))?;
    run.segments
        .iter()
        .find(|(span, _)| span.start <= target.start && target.end <= span.end)
        .map(|(span, source)| (source, target.start - span.start..target.end - span.start))
        .ok_or_else(|| BodyEditError("old_text spans multiple formatted text nodes").into())
}

pub(super) fn replace_range(
    original: &str,
    range: Range<usize>,
    replacement: &str,
) -> Option<String> {
    if original[range.clone()] == *replacement {
        return None;
    }
    let mut result = original.to_owned();
    result.replace_range(range, replacement);
    Some(result)
}
