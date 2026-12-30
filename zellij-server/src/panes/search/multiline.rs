use super::{Grid, Position, SearchDirection, Selection};
use regex_automata::{meta::Regex, util::syntax, Input, Match};
use std::ops::Range;

#[derive(Debug, Clone)]
pub(super) struct MultilineRegex {
    preferred: Regex,
    across_lines: Regex,
}

impl MultilineRegex {
    /// Keep anchors line-relative in both passes. Inline flags override the defaults, so
    /// explicit dot-all is already allowed in the preferred pass.
    pub(super) fn new(pattern: &str, case_insensitive: bool) -> Option<Self> {
        let compile = |dot_matches_new_line| {
            Regex::builder()
                .syntax(
                    syntax::Config::new()
                        .multi_line(true)
                        .case_insensitive(case_insensitive)
                        .dot_matches_new_line(dot_matches_new_line),
                )
                .build(pattern)
                .ok()
        };
        Some(Self {
            preferred: compile(false)?,
            across_lines: compile(true)?,
        })
    }

    /// Index non-overlapping matches in text order. Keep matches that work without implicit
    /// dot-all first, so an older cross-line match can't swallow a newer line-local one.
    fn matches(&self, text: &str, accepts: impl Fn(&Range<usize>) -> bool) -> Vec<Range<usize>> {
        let breaks: Vec<_> = text.match_indices('\n').map(|(offset, _)| offset).collect();
        let mut matches = Vec::new();
        let mut start = 0;
        for m in self.preferred.find_iter(text).map(|m| m.range()) {
            if accepts(&m) {
                self.fill_gap(text, &breaks, start..m.start, &accepts, &mut matches);
                start = m.end;
                matches.push(m);
            }
        }
        self.fill_gap(text, &breaks, start..text.len(), &accepts, &mut matches);
        matches
    }

    /// Find cross-line matches that fit between preferred matches. Bounds restrict what can
    /// be consumed, not what anchors and word boundaries can see around the match.
    fn fill_gap(
        &self,
        text: &str,
        breaks: &[usize],
        mut gap: Range<usize>,
        accepts: &impl Fn(&Range<usize>) -> bool,
        matches: &mut Vec<Range<usize>>,
    ) {
        let first = breaks.partition_point(|&end| end < gap.start);
        let last = breaks.partition_point(|&end| end < gap.end);
        let mut breaks = &breaks[first..last];
        while !breaks.is_empty() {
            let Some(m) = self.find_through_nearest_line(text, &gap, breaks) else {
                break;
            };
            let range = m.range();
            // Don't create extra separator-only matches between the lines matched by `.+`.
            // Patterns that explicitly match a newline can already do so in the first pass.
            if accepts(&range) && text[range.clone()].bytes().any(|byte| byte != b'\n') {
                matches.push(range);
            }
            // An empty match doesn't need a line break and isn't displayed. Advance a
            // whole character to avoid searching the same position again.
            gap.start = if m.is_empty() {
                let Some(next) = text[m.end()..gap.end].chars().next() else {
                    break;
                };
                m.end() + next.len_utf8()
            } else {
                m.end()
            };
            breaks = &breaks[breaks.partition_point(|&end| end < gap.start)..];
        }
    }

    /// Use normal regex greediness within the first logical line on which a match can end.
    fn find_through_nearest_line(
        &self,
        text: &str,
        gap: &Range<usize>,
        breaks: &[usize],
    ) -> Option<Match> {
        let find = |bound| {
            let end = breaks.get(bound).copied().unwrap_or(gap.end);
            self.across_lines
                .find(Input::new(text).span(gap.start..end))
        };
        // Grow the search window geometrically. Scanning the entire gap for every match
        // would make repeated cross-line matches expensive during incremental editing.
        let (mut lower, mut upper) = (0, 0);
        let mut best = loop {
            if let Some(m) = find(upper) {
                break m;
            }
            if upper == breaks.len() {
                return None;
            }
            lower = upper + 1;
            upper = (upper * 2 + 1).min(breaks.len());
        };
        while lower < upper {
            let middle = lower + (upper - lower) / 2;
            if let Some(m) = find(middle) {
                best = m;
                upper = middle;
            } else {
                lower = middle + 1;
            }
        }
        Some(best)
    }
}

/// Nonempty matches in the retained text, using byte offsets relative to the live end.
/// Moving or rewrapping rows leaves those offsets intact. Eviction changes the set of
/// matches, but not the offsets of surviving ones.
#[derive(Debug, Clone)]
pub(super) struct MultilineFind {
    matches: Vec<Range<isize>>,
    viewport: Vec<Range<isize>>,
    active: Option<usize>,
    lines_discarded: u64,
}

impl Grid {
    /// Live output can arrive after a manual scroll to the bottom or a forced scrollback flush.
    /// Drop the index once, then rebuild on the next render or search action, not per PTY batch.
    pub(in crate::panes) fn invalidate_multiline_find(&mut self) {
        if self.search_results.multiline.take().is_some() {
            self.search_results.active = None;
            self.search_results.selections.clear();
            self.search_results.match_count = None;
            self.output_buffer.update_all_lines();
        }
    }

    pub(in crate::panes) fn ensure_multiline_find(&mut self) {
        if self.search_results.multiline_regex.is_some() && self.search_results.multiline.is_none()
        {
            self.rebuild_multiline_find();
        }
    }

    /// Scan the retained output once. Insert newline bytes before logical lines, not soft wraps.
    pub(super) fn rebuild_multiline_find(&mut self) {
        let Some(regex) = self.search_results.multiline_regex.as_ref() else {
            return;
        };
        let active = self
            .search_results
            .multiline
            .as_ref()
            .and_then(MultilineFind::active_range);
        let mut text = String::new();
        let mut viewport_start = 0;
        for (i, row) in self
            .lines_above
            .iter()
            .chain(&self.viewport)
            .chain(&self.lines_below)
            .enumerate()
        {
            if i != 0 && row.is_canonical {
                text.push('\n');
            }
            if i == self.lines_above.len() {
                viewport_start = text.len();
            }
            row.append_search_text(&mut text);
        }
        let len = text.len() as isize;
        let matches = regex
            .matches(&text, |m| {
                self.search_results.accepts_match(&text, m.start, m.end)
            })
            .into_iter()
            .map(|m| (m.start as isize - len)..(m.end as isize - len))
            .collect::<Vec<_>>();
        let mut index = MultilineFind {
            matches,
            viewport: Vec::with_capacity(self.viewport.len()),
            active: None,
            lines_discarded: self.lines_discarded,
        };
        index.set_active(active.as_ref());
        index.project_from_start(self, viewport_start as isize - len);
        self.search_results.match_count = Some(index.matches.len());
        self.search_results.multiline = Some(index);
        self.show_multiline_matches();
    }

    /// Reposition the viewport in the same text after rows move between it and scrollback.
    pub(super) fn multiline_after_scroll(&mut self, direction: SearchDirection) {
        let Some(mut index) = self.search_results.multiline.take() else {
            self.ensure_multiline_find();
            return;
        };
        if index.lines_discarded != self.lines_discarded {
            self.search_results.multiline = Some(index);
            self.rebuild_multiline_find();
            return;
        }
        match direction {
            SearchDirection::Up => {
                // The old bottom row moved to lines_below. Subtract its text and the
                // separator before it, if any, to get the new viewport's end.
                if let (Some(old_end), Some(below)) =
                    (index.viewport.last(), self.lines_below.front())
                {
                    let end = old_end.end
                        - below.search_text_len() as isize
                        - isize::from(below.is_canonical);
                    index.project_from_end(self, end);
                }
            },
            SearchDirection::Down => {
                // The old top row moved into history. The remaining text starts at the same
                // byte even if the bottom row and its continuation were rewrapped together.
                let start = index.viewport.get(1).map(|next| next.start).or_else(|| {
                    let old_end = index.viewport.last()?.end;
                    let new_row = self.viewport.front()?;
                    Some(old_end + isize::from(new_row.is_canonical))
                });
                if let Some(start) = start {
                    index.project_from_start(self, start);
                }
            },
        }
        self.search_results.multiline = Some(index);
        self.show_multiline_matches();
    }

    /// Step through the same ordered ranges used for the total and for highlighting.
    pub(super) fn search_multiline(&mut self, direction: SearchDirection) {
        self.ensure_multiline_find();
        let Some(index) = self.search_results.multiline.as_ref() else {
            return;
        };
        let Some(window) = index.visible_bytes(self) else {
            return;
        };
        let target = match (index.active, direction) {
            (Some(active), SearchDirection::Up) => active.checked_sub(1),
            (Some(active), SearchDirection::Down) => Some(active + 1),
            (None, SearchDirection::Up) => index
                .matches
                .partition_point(|m| m.start < window.end)
                .checked_sub(1),
            (None, SearchDirection::Down) => {
                Some(index.matches.partition_point(|m| m.end <= window.start))
            },
        };
        let Some(target) = target
            .and_then(|i| index.matches.get(i))
            .or_else(|| {
                if !self.search_results.wrap_search {
                    return None;
                }
                match direction {
                    SearchDirection::Up => index.matches.last(),
                    SearchDirection::Down => index.matches.first(),
                }
            })
            .cloned()
        else {
            return;
        };

        // Reveal the start, then expose more of the match if it fits without hiding the start.
        let toward_start = if target.start < window.start {
            SearchDirection::Up
        } else {
            SearchDirection::Down
        };
        while let Some(index) = self.search_results.multiline.as_ref() {
            let Some(window) = index.visible_bytes(self) else {
                break;
            };
            let scroll = match toward_start {
                SearchDirection::Up => target.start < window.start,
                SearchDirection::Down => {
                    target.start >= window.end
                        || (target.end > window.end
                            && index
                                .viewport
                                .get(1)
                                .is_some_and(|next| next.start <= target.start))
                },
            };
            if !scroll {
                break;
            }
            match toward_start {
                SearchDirection::Up => self.scroll_up_one_line(),
                SearchDirection::Down => self.scroll_down_one_line(),
            };
            // Reflow can change the number of stored rows without moving the viewport in the
            // text. Measure progress in the same coordinates as the match.
            let next_window = self
                .search_results
                .multiline
                .as_ref()
                .and_then(|index| index.visible_bytes(self));
            if next_window.as_ref() == Some(&window) {
                break;
            }
        }
        if let Some(index) = self.search_results.multiline.as_mut() {
            index.set_active(Some(&target));
        }
        self.show_multiline_matches();
        // Going through the live end must not release buffered output mid-search.
        self.is_scrolled = true;
    }

    fn show_multiline_matches(&mut self) {
        self.search_results.selections.clear();
        self.search_results.active = None;
        if let Some(index) = &self.search_results.multiline {
            if let Some(window) = index.visible_bytes(self) {
                let first = index.matches.partition_point(|m| m.end <= window.start);
                for (offset, range) in index.matches[first..]
                    .iter()
                    .take_while(|m| m.start < window.end)
                    .enumerate()
                {
                    let selection = index.selection(self, range, &window);
                    self.search_results.selections.push(selection);
                    if index.active == Some(first + offset) {
                        self.search_results.active = Some(selection);
                    }
                }
            }
        }
        self.output_buffer.update_all_lines();
    }
}

impl MultilineFind {
    fn active_range(&self) -> Option<Range<isize>> {
        self.active.and_then(|i| self.matches.get(i)).cloned()
    }

    fn set_active(&mut self, range: Option<&Range<isize>>) {
        self.active = range.and_then(|target| {
            let i = self
                .matches
                .binary_search_by_key(&target.start, |m| m.start)
                .ok()?;
            (self.matches[i] == *target).then_some(i)
        });
    }

    fn project_from_start(&mut self, grid: &Grid, mut start: isize) {
        self.viewport.clear();
        for (i, row) in grid.viewport.iter().enumerate() {
            if i != 0 && row.is_canonical {
                start += 1;
            }
            let end = start + row.search_text_len() as isize;
            self.viewport.push(start..end);
            start = end;
        }
    }

    fn project_from_end(&mut self, grid: &Grid, mut end: isize) {
        self.viewport.clear();
        for row in grid.viewport.iter().rev() {
            let start = end - row.search_text_len() as isize;
            self.viewport.push(start..end);
            end = start - isize::from(row.is_canonical);
        }
        self.viewport.reverse();
    }

    fn visible_bytes(&self, grid: &Grid) -> Option<Range<isize>> {
        let start = self.viewport.first()?.start;
        let end = self.viewport.last()?.end
            + isize::from(grid.lines_below.front().is_some_and(|row| row.is_canonical));
        Some(start..end)
    }

    fn selection(&self, grid: &Grid, range: &Range<isize>, window: &Range<isize>) -> Selection {
        let position = |byte, is_end| {
            if byte < window.start {
                return Position::new(-1, 0);
            }
            if byte >= window.end {
                return Position::new(self.viewport.len() as i32, 0);
            }
            let line = self.viewport.partition_point(|row| row.start <= byte) - 1;
            let row = &self.viewport[line];
            if byte == row.end && is_end {
                // A matched newline ends at the start of the next logical line.
                return Position::new(line as i32 + 1, 0);
            }
            let mut offset = (byte - row.start) as usize;
            let mut column = 0;
            for cell in &grid.viewport[line].columns {
                let bytes = cell.utf8_len();
                if offset < bytes {
                    let col = if is_end {
                        column + cell.width()
                    } else {
                        column
                    };
                    return Position::new(line as i32, col as u16);
                }
                offset -= bytes;
                column += cell.width();
            }
            // Any remaining bytes are single-column trailing blanks.
            Position::new(line as i32, (column + offset + usize::from(is_end)) as u16)
        };
        let mut selection = Selection::default();
        selection.start(position(range.start, false));
        selection.end(position(range.end - 1, true));
        selection
    }
}
