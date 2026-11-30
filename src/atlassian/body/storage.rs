use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;

use crate::adf::xml_escape;

use super::{replace_range, unique_match, BodyEditError, TextReplacement, TextRun};

// Token offsets refer to the original XHTML so attributes, namespace prefixes and
// formatting are preserved byte-for-byte. XML quoted attributes can contain '>'.
static XHTML_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<!--.*?-->|<!\[CDATA\[.*?\]\]>|<(?:[^"'>]|"[^"]*"|'[^']*')*>|[^<]+"#)
        .expect("valid xhtml token regex")
});
static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"&(?:#[xX][0-9a-fA-F]+|#[0-9]+|[a-zA-Z][a-zA-Z0-9]*);")
        .expect("valid html entity regex")
});

fn decode_entities(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut decoded = String::new();
    let mut offsets = vec![(0, 0)];
    let mut previous = 0;
    for entity in ENTITY.find_iter(text) {
        let name = &entity.as_str()[1..entity.len() - 1];
        let value = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ => name.strip_prefix('#').and_then(|number| {
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => number.parse().ok(),
                };
                code.and_then(char::from_u32)
            }),
        };
        decoded.push_str(&text[previous..entity.start()]);
        offsets.push((decoded.len(), entity.start()));
        decoded.push(value.unwrap_or('\u{fffc}'));
        offsets.push((decoded.len(), entity.end()));
        previous = entity.end();
    }
    decoded.push_str(&text[previous..]);
    (decoded, offsets)
}

pub(super) fn replace_storage_text(
    original: &str,
    edit: &TextReplacement,
) -> Result<Option<String>> {
    let mut runs = Vec::new();
    let mut run = TextRun::default();
    let mut skipped = Vec::new();
    let mut end = 0;
    for token in XHTML_TOKEN.find_iter(original) {
        if token.start() != end {
            return Err(BodyEditError("the original body has malformed XHTML").into());
        }
        end = token.end();
        let raw = token.as_str();
        if let Some(tag) = raw.strip_prefix('<') {
            let name = tag
                .trim_start_matches('/')
                .split([' ', '\t', '\r', '\n', '/', '>'])
                .next()
                .unwrap_or("");
            let closing = tag.starts_with('/');
            if closing && skipped.last() == Some(&name) {
                skipped.pop();
            } else if !closing
                && !tag.ends_with("/>")
                && matches!(
                    name,
                    "ac:parameter" | "ac:plain-text-body" | "script" | "style" | "pre"
                )
            {
                skipped.push(name);
            }
            let inline = matches!(
                name,
                "a" | "span"
                    | "strong"
                    | "b"
                    | "em"
                    | "i"
                    | "u"
                    | "s"
                    | "strike"
                    | "sub"
                    | "sup"
                    | "code"
                    | "mark"
                    | "del"
                    | "ins"
                    | "small"
                    | "font"
            );
            if !inline && !run.text.is_empty() {
                runs.push(std::mem::take(&mut run));
            }
        } else if skipped.is_empty() {
            let (decoded, offsets) = decode_entities(raw);
            run.push(&decoded, (token.start(), offsets));
        }
    }
    if end != original.len() || !skipped.is_empty() {
        return Err(BodyEditError("the original body has malformed XHTML").into());
    }
    runs.push(run);
    let ((start, offsets), range) = unique_match(&runs, &edit.old_text)?;
    if edit.old_text == edit.new_text {
        return Ok(None);
    }
    let to_offset = |pos| -> Result<usize> {
        let &(decoded, raw) = offsets
            .iter()
            .rev()
            .find(|(decoded, _)| *decoded <= pos)
            .ok_or(BodyEditError(
                "failed to map decoded offset back to original XHTML",
            ))?;
        Ok(start + raw + pos - decoded)
    };
    let raw_range = to_offset(range.start)?..to_offset(range.end)?;
    Ok(replace_range(
        original,
        raw_range,
        &xml_escape(&edit.new_text),
    ))
}
