//! Rich `DocBlock` -> styled `Vec<Line<'static>>` renderer (Unicode width-aware)
//! backed by `bitefoundry_tui_chrome::cache::{DualHasher, FrameLruCache}`.

mod blocks;
#[cfg(test)]
mod tests;

use std::{borrow::Cow, cell::RefCell, sync::Arc};

use bitefoundry_html::layout::{wrap_styled_spans, WrapPrefix};
use bitefoundry_tui_chrome::{DualHasher, FrameLruCache};
use ratatui::text::{Line, Span};
use rustc_hash::FxBuildHasher;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{img_preview::DecodedImageCache, models::DocBlock, ui::theme::Theme};

pub use bitefoundry_tui_chrome::truncate_width;
pub use blocks::inline_nodes_to_spans_with_hrefs;

use blocks::render_block_list;

const SECTION_RENDER_CACHE_MAX: usize = 1024;
const SECTION_FLAG_INLINE_IMAGES: u8 = 1 << 0;
const SECTION_FLAG_SHOW_HREFS: u8 = 1 << 1;

/// Pads `text` on the right with spaces to reach at least `target_width` display columns.
pub fn pad_right_width(text: &str, target_width: usize) -> String {
    let w = text.width();
    if w >= target_width {
        text.to_string()
    } else {
        let mut out = String::with_capacity(text.len() + (target_width - w));
        out.push_str(text);
        for _ in 0..(target_width - w) {
            out.push(' ');
        }
        out
    }
}

/// Wraps plain text into lines of at most `max_width` display columns (CJK-aware, UTF-8 safe).
pub fn wrap_plain_text(text: &str, max_width: usize) -> Vec<String> {
    let w = max_width.max(1);
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut cur_w = 0usize;
        for ch in line.chars() {
            let cw = ch.width().unwrap_or(0);
            if cur_w + cw > w && !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                cur_w = 0;
            }
            current.push(ch);
            cur_w += cw;
        }
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub(crate) fn blocks_or_markdown<'a>(
    blocks: &'a [DocBlock],
    markdown: Option<&str>,
) -> Cow<'a, [DocBlock]> {
    match markdown {
        Some(text) if blocks.is_empty() => Cow::Owned(crate::adf::parse_markdown(text)),
        _ => Cow::Borrowed(blocks),
    }
}

/// Renders a slice of `DocBlock`s into styled ratatui `Line`s wrapped to `width`.
pub fn render_blocks(
    blocks: &[DocBlock],
    width: u16,
    theme: &Theme,
    image_cache: Option<&DecodedImageCache>,
    inline_images: bool,
) -> Vec<Line<'static>> {
    render_blocks_with_options(blocks, width, theme, image_cache, inline_images, false)
}

/// Renders a slice of `DocBlock`s into styled ratatui `Line`s with optional inline `(href)` URL display.
pub fn render_blocks_with_options(
    blocks: &[DocBlock],
    width: u16,
    theme: &Theme,
    image_cache: Option<&DecodedImageCache>,
    inline_images: bool,
    show_hrefs: bool,
) -> Vec<Line<'static>> {
    render_blocks_with_prefix(
        blocks,
        width,
        theme,
        image_cache,
        inline_images,
        show_hrefs,
        &[],
    )
}

/// Renders a slice of `DocBlock`s into styled ratatui `Line`s with a leading `prefix` baked into
/// each line during wrapping (avoiding post-hoc `Vec::insert(0, ...)` shifts).
pub fn render_blocks_with_prefix(
    blocks: &[DocBlock],
    width: u16,
    theme: &Theme,
    image_cache: Option<&DecodedImageCache>,
    inline_images: bool,
    show_hrefs: bool,
    prefix: &[Span<'static>],
) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let w = width as usize;
    let mut out = Vec::new();
    render_block_list(
        blocks,
        w,
        theme,
        image_cache,
        inline_images,
        show_hrefs,
        prefix,
        &mut out,
    );
    let prefix_w: usize = prefix.iter().map(|s| s.content.width()).sum();
    while out
        .last()
        .is_some_and(|l| l.spans.is_empty() || l.width() <= prefix_w)
    {
        out.pop();
    }
    out
}

/// Wraps a sequence of styled spans into `Line<'static>`s fitting `width` display columns.
pub fn wrap_spans_with_prefix(
    spans: &[Span<'static>],
    width: usize,
    first_prefix: &[Span<'static>],
    cont_prefix: &[Span<'static>],
) -> Vec<Line<'static>> {
    wrap_styled_spans(
        spans,
        width,
        WrapPrefix {
            first: first_prefix,
            cont: cont_prefix,
        },
    )
}

/// Allocation-free theme signature covering every palette token read by rich document renderers.
pub(crate) fn theme_render_sig(theme: &Theme) -> u64 {
    let mut h = DualHasher::new(0x5448_454D_4553_4947);
    h.write_hash(&theme.no_color);
    h.write_hash(&theme.accent);
    h.write_hash(&theme.accent_soft);
    h.write_hash(&theme.bg_canvas);
    h.write_hash(&theme.fg_primary);
    h.write_hash(&theme.fg_muted);
    h.write_hash(&theme.border);
    h.write_hash(&theme.success);
    h.write_hash(&theme.warning);
    h.write_hash(&theme.error);
    h.write_hash(&theme.jira_cobalt);
    h.write_hash(&theme.confluence_teal);
    h.write_hash(&theme.note);
    h.write_hash(&theme.chip_bg);
    h.write_hash(&theme.chip_fg);
    h.write_hash(&theme.wiki_chip_bg);
    h.write_hash(&theme.mention_bg);
    h.write_hash(&theme.mention_fg);
    h.write_hash(&theme.code_bg);
    h.write_hash(&theme.lozenge_todo_bg);
    h.write_hash(&theme.lozenge_todo_fg);
    h.write_hash(&theme.lozenge_progress_bg);
    h.write_hash(&theme.lozenge_progress_fg);
    h.write_hash(&theme.lozenge_done_bg);
    h.write_hash(&theme.lozenge_done_fg);
    h.finish_mixed()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SectionRenderKey {
    content_hash: (u64, u64),
    env_sig: (u64, u64),
    width: u16,
    prefix_tag: u8,
    flags: u8,
}

type SectionCache = FrameLruCache<SectionRenderKey, Arc<[Line<'static>]>, FxBuildHasher>;

thread_local! {
    static SECTION_RENDER_CACHE: RefCell<SectionCache> =
        RefCell::new(FrameLruCache::with_capacity_and_hasher(SECTION_RENDER_CACHE_MAX, FxBuildHasher));
    #[cfg(test)]
    static SECTION_RENDER_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Advances the active frame clock on the section render cache so entries touched during the
/// active frame are pinned against mid-draw eviction.
pub(crate) fn bump_section_render_frame() {
    SECTION_RENDER_CACHE.with_borrow_mut(|cache| {
        cache.bump_frame();
    });
}

#[cfg(test)]
pub(crate) fn reset_section_render_cache_for_tests() {
    SECTION_RENDER_CACHE.with_borrow_mut(FrameLruCache::clear);
    SECTION_RENDER_MISSES.set(0);
}

#[cfg(test)]
pub(crate) fn section_render_misses_for_tests() -> usize {
    SECTION_RENDER_MISSES.get()
}

/// Renders a document body or comment section through a frame-pinned [`FrameLruCache`] so
/// single-comment additions or metadata edits reuse unchanged body/comment `Arc<[Line<'static>]>`
/// slices in O(1) without re-parsing Markdown or re-wrapping styled spans.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_blocks_or_markdown_cached(
    blocks: &[DocBlock],
    markdown: Option<&str>,
    width: u16,
    theme: &Theme,
    image_cache: Option<&DecodedImageCache>,
    inline_images: bool,
    show_hrefs: bool,
    prefix: &[Span<'static>],
    prefix_tag: u8,
) -> Arc<[Line<'static>]> {
    if width == 0 {
        return Arc::from([]);
    }

    let mut ch = DualHasher::new(0x5345_4354_434F_4E54);
    if blocks.is_empty() {
        ch.write_hash(&0u8);
        ch.write_str(markdown.unwrap_or(""));
    } else {
        ch.write_hash(&1u8);
        ch.write_hash(&blocks);
    }
    let content_hash = ch.finish();

    let mut eh = DualHasher::new(0x5345_4354_454E_5653);
    eh.write_hash(&theme_render_sig(theme));
    if inline_images {
        if let Some(cache) = image_cache {
            eh.write_hash(&cache.len());
            eh.write_hash(&cache.total_bytes());
        }
    }
    let env_sig = eh.finish();

    let mut flags = 0u8;
    if inline_images && image_cache.is_some() {
        flags |= SECTION_FLAG_INLINE_IMAGES;
    }
    if show_hrefs {
        flags |= SECTION_FLAG_SHOW_HREFS;
    }

    let key = SectionRenderKey {
        content_hash,
        env_sig,
        width,
        prefix_tag,
        flags,
    };

    if let Some(hit) = SECTION_RENDER_CACHE.with_borrow_mut(|cache| {
        let frame = cache.frame();
        cache.get_cloned(&key, frame)
    }) {
        return hit;
    }

    #[cfg(test)]
    SECTION_RENDER_MISSES.set(SECTION_RENDER_MISSES.get() + 1);

    let resolved = blocks_or_markdown(blocks, markdown);
    let rendered: Arc<[Line<'static>]> = if resolved.is_empty() {
        Arc::from([])
    } else {
        Arc::from(render_blocks_with_prefix(
            &resolved,
            width,
            theme,
            image_cache,
            inline_images,
            show_hrefs,
            prefix,
        ))
    };

    SECTION_RENDER_CACHE.with_borrow_mut(|cache| {
        let frame = cache.frame();
        cache.insert(key, frame, Arc::clone(&rendered));
    });
    rendered
}
