//! Segmented document line cache (`SegmentedLineStream`) and frame-pinned LRU cache
//! (`FrameLruCache`) backed by `bitefoundry_tui_chrome::cache`.

use std::sync::Arc;

use bitefoundry_tui_chrome::{FrameLruCache, SegmentedLineStream, SegmentedLineStreamBuilder};
use ratatui::text::Line;
use rustc_hash::FxBuildHasher;

const DOC_RENDER_CACHE_MAX: usize = 32;

/// One clickable hit span cached alongside rendered document lines.
#[derive(Debug, Clone)]
pub(crate) struct CachedLineHit {
    pub line_idx: usize,
    pub x_offset: u16,
    pub width: Option<u16>,
    pub target: crate::ui::hitmap::HitTarget,
}

/// Segmented key-cached rendered lines & sorted hit targets for `confluence_view` / `issue_view`
/// scroll frames. Body and comment sections are shared via `Arc<[Line<'static>]>` with cumulative
/// `prefix_sums` so viewport slicing and hit-target lookup both run in O(log N + viewport).
#[derive(Debug, Clone)]
pub(crate) struct CachedRenderedDoc {
    stream: SegmentedLineStream<Line<'static>>,
    pub action_row: usize,
    pub hits: Arc<[CachedLineHit]>,
}

impl CachedRenderedDoc {
    pub(crate) fn total_lines(&self) -> usize {
        self.stream.total_lines()
    }

    pub(crate) fn slice_lines(&self, start: usize, end: usize) -> Vec<Line<'static>> {
        let total = self.total_lines();
        let clamped_start = start.min(total);
        let clamped_end = end.min(total);
        if clamped_start >= clamped_end {
            return Vec::new();
        }
        let height = clamped_end - clamped_start;
        let mut out = Vec::with_capacity(height);
        self.stream
            .for_each_visible_line(clamped_start, height, |_, _, _, line| {
                out.push(line.clone());
            });
        out
    }

    pub(crate) fn visible_hits(&self, start: usize, end: usize) -> &[CachedLineHit] {
        if start >= end || self.hits.is_empty() {
            return &[];
        }
        let lo = self.hits.partition_point(|h| h.line_idx < start);
        let hi = lo + self.hits[lo..].partition_point(|h| h.line_idx < end);
        &self.hits[lo..hi]
    }

    pub(crate) fn to_vec(&self) -> Vec<Line<'static>> {
        self.slice_lines(0, self.total_lines())
    }
}

/// Accumulates styled line segments (`Arc<[Line<'static>]>`) and sorted hit targets into a
/// [`CachedRenderedDoc`] without cloning cached body/comment slices into a flat buffer.
#[derive(Default)]
pub(crate) struct SegmentedDocBuilder {
    builder: SegmentedLineStreamBuilder<Line<'static>>,
    pending: Vec<Line<'static>>,
    hits: Vec<CachedLineHit>,
}

impl SegmentedDocBuilder {
    pub(crate) fn len(&self) -> usize {
        self.builder.total_lines() + self.pending.len()
    }

    pub(crate) fn push_line(&mut self, line: Line<'static>) {
        self.pending.push(line);
    }

    pub(crate) fn extend_lines(&mut self, lines: impl IntoIterator<Item = Line<'static>>) {
        self.pending.extend(lines);
    }

    pub(crate) fn push_segment(&mut self, seg: Arc<[Line<'static>]>) {
        if seg.is_empty() {
            return;
        }
        self.flush_pending();
        self.builder.push_segment((), seg);
    }

    pub(crate) fn push_hit(&mut self, hit: CachedLineHit) {
        self.hits.push(hit);
    }

    fn flush_pending(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let chunk: Arc<[Line<'static>]> = Arc::from(std::mem::take(&mut self.pending));
        self.builder.push_segment((), chunk);
    }

    pub(crate) fn finish(mut self, action_row: usize) -> CachedRenderedDoc {
        self.flush_pending();
        debug_assert!(self.hits.windows(2).all(|w| w[0].line_idx <= w[1].line_idx));
        CachedRenderedDoc {
            stream: self.builder.build(),
            action_row,
            hits: Arc::from(self.hits),
        }
    }
}

/// Bounded frame-pinned LRU cache for assembled [`CachedRenderedDoc`]s backed by
/// [`bitefoundry_tui_chrome::FrameLruCache`].
pub(crate) struct DocRenderCache {
    inner: FrameLruCache<u64, CachedRenderedDoc, FxBuildHasher>,
}

impl std::fmt::Debug for DocRenderCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocRenderCache")
            .field("len", &self.inner.len())
            .field("capacity", &self.inner.capacity())
            .finish()
    }
}

impl Default for DocRenderCache {
    fn default() -> Self {
        Self::new()
    }
}

impl DocRenderCache {
    pub(crate) fn new() -> Self {
        Self {
            inner: FrameLruCache::with_capacity_and_hasher(DOC_RENDER_CACHE_MAX, FxBuildHasher),
        }
    }

    pub(crate) fn get(&mut self, key: u64) -> Option<CachedRenderedDoc> {
        let frame = self.inner.bump_frame();
        self.inner.get_cloned(&key, frame)
    }

    pub(crate) fn insert(&mut self, key: u64, doc: CachedRenderedDoc) {
        let frame = self.inner.frame();
        self.inner.insert(key, frame, doc);
    }

    pub(crate) fn clear(&mut self) {
        self.inner.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.inner.len()
    }
}
