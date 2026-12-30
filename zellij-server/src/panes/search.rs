use super::Selection;
use crate::output::OutputBuffer;
use crate::panes::grapheme_join;
use crate::panes::terminal_character::TerminalCharacter;
use crate::panes::{Grid, Row};
use regex::{Regex, RegexBuilder};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::fmt::Debug;
use zellij_utils::input::actions::SearchDirection;
use zellij_utils::position::Position;

mod multiline;
use multiline::{MultilineFind, MultilineRegex};

const MULTILINE_FIND_PREFIX: &str = r"\m";

/// A match can extend above or below the viewport.
fn repaint_search_match(output: &mut OutputBuffer, selection: &Selection, height: usize) {
    let start = selection.start.line().max(0) as usize;
    let end = selection.end.line().saturating_add(1).max(0) as usize;
    let end = end.min(height);
    if start < end {
        output.update_lines(start, end - 1);
    }
}

fn is_word_boundary(x: &Option<char>) -> bool {
    x.map_or(true, |c| !c.is_alphanumeric() && c != '_')
}

fn selection_contains_position(selection: &Selection, position: Position) -> bool {
    let Ok(line) = usize::try_from(position.line()) else {
        return false;
    };
    selection.contains(line, position.column())
}

fn search_selection_matches_anchor(selection: &Selection, anchor: &Selection) -> bool {
    let selection = selection.sorted();
    let anchor = anchor.sorted();
    selection == anchor
        || selection_contains_position(&selection, anchor.start)
        || selection_contains_position(&anchor, selection.start)
}

struct HaystackCell {
    byte_start: usize,
    row: isize,
    column: usize,
    width: usize,
}

struct Haystack {
    text: String,
    cells: Vec<HaystackCell>,
}

impl Haystack {
    fn from_rows<'a>(rows: impl Iterator<Item = (isize, &'a Row)>) -> Self {
        let mut text = String::new();
        let mut cells = Vec::new();
        for (row, current) in rows {
            let mut column = 0;
            for cell in &current.with_trailing_blanks().columns {
                cells.push(HaystackCell {
                    byte_start: text.len(),
                    row,
                    column,
                    width: cell.width(),
                });
                cell.push_text_to(&mut text);
                column += cell.width();
            }
        }
        Haystack { text, cells }
    }

    fn cell_containing(&self, byte_offset: usize) -> Option<&HaystackCell> {
        let index = self
            .cells
            .partition_point(|cell| cell.byte_start <= byte_offset)
            .checked_sub(1)?;
        self.cells.get(index)
    }

    fn selection(&self, start: usize, end: usize) -> Option<Selection> {
        let first = self.cell_containing(start)?;
        let last = self.cell_containing(end.checked_sub(1)?)?;
        let mut selection = Selection::default();
        selection.start(Position::new(first.row as i32, first.column as u16));
        selection.end(Position::new(
            last.row as i32,
            (last.column + last.width) as u16,
        ));
        Some(selection)
    }
}

struct FoldedText {
    text: String,
    original_starts: Vec<(usize, usize)>,
}

impl FoldedText {
    fn new(original: &str) -> Self {
        let mut text = String::with_capacity(original.len());
        let mut original_starts = Vec::with_capacity(original.len() + 1);
        for (offset, c) in original.char_indices() {
            original_starts.push((text.len(), offset));
            text.extend(c.to_lowercase());
        }
        original_starts.push((text.len(), original.len()));
        FoldedText {
            text,
            original_starts,
        }
    }

    fn original_offset(&self, folded_offset: usize) -> Option<usize> {
        self.original_starts
            .binary_search_by_key(&folded_offset, |(folded, _)| *folded)
            .ok()
            .map(|index| self.original_starts[index].1)
    }
}

fn fold_case(text: &str) -> String {
    text.chars().flat_map(|c| c.to_lowercase()).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SearchStatus {
    InvalidRegex,
    MatchCount(usize),
}

impl SearchStatus {
    /// Feedback shown next to the query, including the total when the pattern is valid.
    pub(crate) fn label(self) -> Cow<'static, str> {
        match self {
            Self::InvalidRegex => "invalid regex".into(),
            Self::MatchCount(0) => "no matches".into(),
            Self::MatchCount(1) => "1 match".into(),
            Self::MatchCount(count) => format!("{count} matches").into(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchResult {
    // What we have already found in the viewport
    pub selections: Vec<Selection>,
    // Which of the selections we found is currently 'active' (highlighted differently)
    pub active: Option<Selection>,
    // Remember the active match while manual scrolling takes it outside the viewport.
    // Multiline Find tracks its active match separately in the byte index.
    offscreen_active: Option<Selection>,
    // What we are looking for
    pub needle: String,
    // Literal search's case toggle. Find defaults to smart case instead.
    pub case_insensitive: bool,
    // Only search whole words, not parts inside a word
    pub whole_word_only: bool, // TODO
    // Jump from the bottom to the top (or vice versa), if we run out of lines to search
    pub wrap_search: bool,
    // A Find session keeps its original viewport even when its query is empty or invalid.
    find_origin: Option<u64>,
    find_case_insensitive_override: Option<bool>,
    regex: Option<Regex>,
    multiline_regex: Option<MultilineRegex>,
    multiline: Option<MultilineFind>,
    match_count: Option<usize>,
}

impl SearchResult {
    /// Empty queries have no status. Literal Look only records a total if it found nothing.
    pub(super) fn status(&self) -> Option<SearchStatus> {
        if self.is_find() && !self.find_pattern().is_empty() && !self.has_find_regex() {
            Some(SearchStatus::InvalidRegex)
        } else {
            self.match_count.map(SearchStatus::MatchCount)
        }
    }
    pub(super) fn is_find(&self) -> bool {
        self.find_origin.is_some()
    }

    fn is_multiline_find(&self) -> bool {
        self.is_find() && self.needle.starts_with(MULTILINE_FIND_PREFIX)
    }

    fn find_pattern(&self) -> &str {
        self.needle
            .strip_prefix(MULTILINE_FIND_PREFIX)
            .unwrap_or(&self.needle)
    }

    /// Use smart case unless the user explicitly toggled case sensitivity in this Find session.
    fn find_case_insensitive(&self) -> bool {
        self.find_case_insensitive_override
            .unwrap_or_else(|| !self.find_pattern().chars().any(char::is_uppercase))
    }

    fn has_find_regex(&self) -> bool {
        self.regex.is_some() || self.multiline_regex.is_some()
    }

    /// Compile the appropriate matcher after stripping the Find-only prefix.
    fn compile_find(&mut self) {
        let pattern = self.find_pattern();
        let case_insensitive = self.find_case_insensitive();
        let (regex, multiline_regex) = if pattern.is_empty() {
            (None, None)
        } else if self.is_multiline_find() {
            (None, MultilineRegex::new(pattern, case_insensitive))
        } else {
            (
                RegexBuilder::new(pattern)
                    .case_insensitive(case_insensitive)
                    .build()
                    .ok(),
                None,
            )
        };
        self.regex = regex;
        self.multiline_regex = multiline_regex;
        if !self.has_find_regex() {
            self.multiline = None;
            self.match_count = None;
        }
    }
    /// This is only used for Debug formatting Grid, which itself is only used
    /// for tests.
    #[allow(clippy::ptr_arg)]
    pub(crate) fn mark_search_results_in_row(&self, row: &mut Cow<Row>, ridx: usize) {
        for s in &self.selections {
            if s.contains_row(ridx) {
                let replacement_char = if Some(s) == self.active.as_ref() {
                    '_'
                } else {
                    '#'
                };

                let (skip, take) = if ridx as isize == s.start.line() {
                    let skip = s.start.column();
                    let take = if s.end.line() == s.start.line() {
                        s.end.column() - s.start.column()
                    } else {
                        usize::MAX
                    };
                    (skip, take)
                } else if ridx as isize == s.end.line() {
                    // We wrapped a line and the end is in this row, so take from the beginning to the end
                    (0, s.end.column())
                } else {
                    // We are in the middle (start is above and end is below), so mark all
                    (0, usize::MAX)
                };

                let take_end = skip.saturating_add(take);
                let mut column = 0;
                for cell in row.to_mut().columns.iter_mut() {
                    let width = cell.width();
                    if column >= skip && column < take_end {
                        *cell = TerminalCharacter::new(replacement_char);
                    }
                    column += width;
                }
            }
        }
    }

    pub fn has_modifiers_set(&self) -> bool {
        self.wrap_search || self.whole_word_only || self.case_insensitive
    }

    fn find_matches_in(&self, haystack: &Haystack) -> Vec<(usize, usize)> {
        let original = haystack.text.as_str();
        let mut found = Vec::new();
        let folded;
        let folded_needle;
        let (search_text, needle) = if self.case_insensitive {
            folded = FoldedText::new(original);
            folded_needle = fold_case(&self.needle);
            (folded.text.as_str(), folded_needle.as_str())
        } else {
            folded = FoldedText {
                text: String::new(),
                original_starts: Vec::new(),
            };
            (original, self.needle.as_str())
        };
        if needle.is_empty() {
            return found;
        }
        let mut position = 0;
        while position <= search_text.len() {
            let Some(relative) = search_text[position..].find(needle) else {
                break;
            };
            let start = position + relative;
            let end = start + needle.len();
            let original_range = if self.case_insensitive {
                folded
                    .original_offset(start)
                    .zip(folded.original_offset(end))
            } else {
                Some((start, end))
            };
            let accepted = original_range.filter(|(original_start, original_end)| {
                self.accepts_match(original, *original_start, *original_end)
            });
            match accepted {
                Some(range) => {
                    found.push(range);
                    position = end;
                },
                None => {
                    position = start
                        + search_text[start..]
                            .chars()
                            .next()
                            .map(|c| c.len_utf8())
                            .unwrap_or(1);
                },
            }
        }
        found
    }

    fn accepts_match(&self, text: &str, start: usize, end: usize) -> bool {
        if start >= end {
            return false;
        }
        if !grapheme_join::is_boundary_at(text, start) || !grapheme_join::is_boundary_at(text, end)
        {
            return false;
        }
        if self.whole_word_only {
            let before = text[..start].chars().next_back();
            let after = text[end..].chars().next();
            if !is_word_boundary(&before) || !is_word_boundary(&after) {
                return false;
            }
        }
        true
    }

    /// Search a row and its tail.
    /// The tail are all the non-canonical lines below `row`, with `row` not necessarily being canonical itself.
    pub(crate) fn search_row(&self, ridx: usize, row: &Row, tail: &[&Row]) -> Vec<Selection> {
        let mut res = Vec::new();
        if self.needle.is_empty() || row.columns.is_empty() {
            return res;
        }
        let rows = std::iter::once(row)
            .chain(tail.iter().copied())
            .enumerate()
            .map(|(offset, row)| ((ridx + offset) as isize, row));
        let haystack = Haystack::from_rows(rows);
        res.extend(
            self.find_matches_in(&haystack)
                .into_iter()
                .filter_map(|(start, end)| haystack.selection(start, end))
                .filter(|selection| selection.start.line() == ridx as isize),
        );
        res
    }

    pub(crate) fn move_active_selection_to_next(&mut self) {
        if let Some(active_idx) = self.active {
            self.active = self
                .selections
                .iter()
                .skip_while(|s| *s != &active_idx)
                .nth(1)
                .cloned();
        } else {
            self.active = self.selections.first().cloned();
        }
    }

    pub(crate) fn move_active_selection_to_prev(&mut self) {
        if let Some(active_idx) = self.active {
            self.active = self
                .selections
                .iter()
                .rev()
                .skip_while(|s| *s != &active_idx)
                .nth(1)
                .cloned();
        } else {
            self.active = self.selections.last().cloned();
        }
    }

    pub(crate) fn unset_active_selection_if_nonexistent(&mut self) {
        // The caller rebuilt the selections for new geometry or a changed search option.
        self.offscreen_active = None;
        if let Some(active_idx) = self.active {
            if !self.selections.contains(&active_idx) {
                self.active = None;
            }
        }
    }

    pub(crate) fn move_down(
        &mut self,
        amount: usize,
        viewport: &VecDeque<Row>,
        grid_height: usize,
    ) -> bool {
        let mut found_something = false;
        self.selections.iter_mut().for_each(|x| x.move_down(amount));

        // Throw out all search-results outside of the new viewport
        self.adjust_selections_to_moved_viewport(grid_height);

        // Search the new line for our needle
        if !self.needle.is_empty() {
            if let Some(row) = viewport.front() {
                let mut tail = Vec::new();
                loop {
                    let tail_idx = 1 + tail.len();
                    if tail_idx < viewport.len() && !viewport[tail_idx].is_canonical {
                        tail.push(&viewport[tail_idx]);
                    } else {
                        break;
                    }
                }
                let selections = self.search_row(0, row, &tail);
                for selection in selections.iter().rev() {
                    self.selections.insert(0, *selection);
                    found_something = true;
                }
            }
        }
        self.update_active_after_scroll(grid_height, |selection| selection.move_down(amount));
        found_something
    }

    pub(crate) fn move_up(
        &mut self,
        amount: usize,
        viewport: &VecDeque<Row>,
        lines_below: &VecDeque<Row>,
        grid_height: usize,
    ) -> bool {
        let mut found_something = false;
        self.selections.iter_mut().for_each(|x| x.move_up(amount));
        // Throw out all search-results outside of the new viewport
        self.adjust_selections_to_moved_viewport(grid_height);

        // Search the new line for our needle
        if !self.needle.is_empty() {
            if let Some(row) = viewport.back() {
                let tail: Vec<&Row> = lines_below.iter().take_while(|r| !r.is_canonical).collect();
                let selections = self.search_row(viewport.len() - 1, row, &tail);
                for selection in selections {
                    // We are only interested in results that start in the this new row
                    if selection.start.line() as usize == viewport.len() - 1 {
                        self.selections.push(selection);
                        found_something = true;
                    }
                }
            }
        }
        self.update_active_after_scroll(grid_height, |selection| selection.move_up(amount));
        found_something
    }

    fn adjust_selections_to_moved_viewport(&mut self, grid_height: usize) {
        self.selections
            .retain(|s| Self::intersects_viewport(s, grid_height));
    }

    fn intersects_viewport(selection: &Selection, height: usize) -> bool {
        selection.end.line() >= 0 && selection.start.line() < height as isize
    }

    /// Translate the active match and recheck it against the newly visible results before drawing it.
    fn update_active_after_scroll(&mut self, height: usize, shift: impl FnOnce(&mut Selection)) {
        let offscreen_active = self.offscreen_active.take();
        let Some(mut selection) = self.active.take().or(offscreen_active) else {
            return;
        };
        shift(&mut selection);
        if self.selections.contains(&selection) {
            self.active = Some(selection);
        } else if selection.start.line() < 0 || selection.start.line() >= height as isize {
            // Look detects a wrapped match when its start comes into view, which can be
            // later than the first visible part of that match.
            self.offscreen_active = Some(selection);
        }
    }
}

impl Grid {
    pub fn search_down(&mut self) {
        self.search_scrollbuffer(SearchDirection::Down);
    }

    pub fn search_up(&mut self) {
        self.search_scrollbuffer(SearchDirection::Up);
    }

    pub fn clear_search(&mut self) {
        // Clearing all previous highlights
        for res in &self.search_results.selections {
            repaint_search_match(&mut self.output_buffer, res, self.height);
        }
        self.search_results = Default::default();
    }

    /// Remember the bottom of the current viewport, even if it is above the live end.
    pub(super) fn start_find(&mut self) {
        self.clear_search();
        self.search_results.find_origin = Some(self.find_viewport_end());
        self.search_results.wrap_search = true;
    }

    /// Recompile with the edited query's smart case and select the nearest older match.
    /// Returns false when the pane is not in an editable Find session.
    pub(super) fn update_find(&mut self, needle: &str) -> bool {
        let Some(origin) = self.search_results.find_origin else {
            return false;
        };
        if self.search_results.needle == needle {
            return true;
        }
        let wrap_search = self.search_results.wrap_search;
        let whole_word_only = self.search_results.whole_word_only;
        let find_case_insensitive_override = self.search_results.find_case_insensitive_override;
        // Drop the previous results before moving back, so scrolling does not search stale text.
        self.clear_search();
        self.restore_find_viewport(origin);
        self.search_results = SearchResult {
            needle: needle.to_owned(),
            find_origin: Some(origin),
            wrap_search,
            whole_word_only,
            find_case_insensitive_override,
            ..Default::default()
        };
        self.search_results.compile_find();
        self.select_first_find_match();
        true
    }

    fn select_first_find_match(&mut self) {
        if !self.search_results.has_find_regex() {
            return;
        }
        if self.search_results.is_multiline_find() {
            self.search_multiline(SearchDirection::Up);
            self.is_scrolled = true;
            return;
        }
        let count = self.count_find_matches();
        if count > 0 {
            self.search_viewport();
            let origin = self.find_viewport_end();
            self.search_up();
            if self.search_results.active.is_none() {
                // Scrolling can reflow an offscreen line, so its match may no longer be visible.
                self.restore_find_viewport(origin);
            }
        }
        self.search_results.match_count = Some(count);
        self.is_scrolled = true;
    }

    /// Count nonempty matches once per pattern across the retained buffer, including soft wraps.
    /// This must not move the viewport: a missing pattern also leaves navigation disabled.
    fn count_find_matches(&self) -> usize {
        let Some(regex) = &self.search_results.regex else {
            return 0;
        };
        let mut rows = self
            .lines_above
            .iter()
            .chain(&self.viewport)
            .chain(&self.lines_below)
            .peekable();
        let mut text = String::new();
        let mut count = 0;
        while let Some(first) = rows.next() {
            text.clear();
            first.append_search_text(&mut text);
            while let Some(row) = rows.next_if(|row| !row.is_canonical) {
                row.append_search_text(&mut text);
            }
            count += regex
                .find_iter(&text)
                .filter(|m| self.search_results.accepts_match(&text, m.start(), m.end()))
                .count();
        }
        count
    }

    fn restore_find_viewport(&mut self, origin: u64) {
        let mut current = self.find_viewport_end();
        if current > origin {
            while current > origin && !self.lines_above.is_empty() {
                self.scroll_up_one_line();
                let next = self.find_viewport_end();
                if next >= current {
                    break;
                }
                current = next;
            }
        } else {
            while current < origin && !self.lines_below.is_empty() {
                self.scroll_down_one_line();
                let next = self.find_viewport_end();
                if next <= current {
                    break;
                }
                current = next;
            }
        }
    }

    pub fn set_search_string(&mut self, needle: &str) {
        self.search_results.needle = needle.to_string();
        self.search_results.match_count = None;
        self.search_viewport();
        // If the current viewport does not contain any hits,
        // we jump around until we find something. Starting
        // going backwards.
        if self.search_results.selections.is_empty() {
            self.search_up();
        }
        if self.search_results.selections.is_empty() {
            self.search_down();
        }
        self.search_results.match_count = self.search_results.selections.is_empty().then_some(0);
        // Look chooses an active match at the selected text when possible.
        self.search_results.active = None;
        self.is_scrolled = true;
    }

    /// Set the search string and make the match at the given selection active if visible.
    pub fn set_search_string_with_active_selection(
        &mut self,
        needle: &str,
        active_selection: Option<Selection>,
    ) {
        self.set_search_string(needle);
        if let Some(active_selection) = active_selection {
            self.activate_search_result_at_selection(active_selection);
        }
    }

    fn activate_search_result_at_selection(&mut self, active_selection: Selection) {
        let active_selection = active_selection.sorted();
        let Some(active_result) = self
            .search_results
            .selections
            .iter()
            .find(|selection| search_selection_matches_anchor(selection, &active_selection))
            .copied()
        else {
            return;
        };

        if let Some(previous_active) = self.search_results.active {
            repaint_search_match(&mut self.output_buffer, &previous_active, self.height);
        }
        self.search_results.active = Some(active_result);
        repaint_search_match(&mut self.output_buffer, &active_result, self.height);
    }

    pub fn search_viewport(&mut self) {
        if self.search_results.is_multiline_find() {
            self.rebuild_multiline_find();
            return;
        }
        if self.search_results.is_find() {
            if self.search_results.regex.is_some() {
                for ridx in 0..self.viewport.len() {
                    if ridx == 0 || self.viewport[ridx].is_canonical {
                        for selection in self.find_line_matches(ridx) {
                            repaint_search_match(&mut self.output_buffer, &selection, self.height);
                            self.search_results.selections.push(selection);
                        }
                    }
                }
            }
            return;
        }
        for ridx in 0..self.viewport.len() {
            let row = &self.viewport[ridx];
            let mut tail = Vec::new();
            loop {
                let tail_idx = ridx + tail.len() + 1;
                if tail_idx < self.viewport.len() && !self.viewport[tail_idx].is_canonical {
                    tail.push(&self.viewport[tail_idx]);
                } else {
                    break;
                }
            }
            let selections = self.search_results.search_row(ridx, row, &tail);
            for sel in &selections {
                repaint_search_match(&mut self.output_buffer, sel, self.height);
            }

            for selection in selections {
                self.search_results.selections.push(selection);
            }
        }
    }

    /// Search the entire logical output line containing `ridx`, even if a soft wrap puts part
    /// of it outside the viewport. Anchors such as `^` and `$` only see real line boundaries.
    fn find_line_matches(&self, ridx: usize) -> Vec<Selection> {
        let Some(regex) = &self.search_results.regex else {
            return vec![];
        };
        let first = (0..=ridx)
            .rev()
            .find(|&i| self.viewport[i].is_canonical)
            .unwrap_or(0);
        let end = (ridx + 1..self.viewport.len())
            .find(|&i| self.viewport[i].is_canonical)
            .unwrap_or(self.viewport.len());
        let above_start = if first == 0 && !self.viewport[0].is_canonical {
            self.lines_above
                .iter()
                .rposition(|row| row.is_canonical)
                .unwrap_or(0)
        } else {
            self.lines_above.len()
        };
        let above = self
            .lines_above
            .range(above_start..)
            .enumerate()
            .map(|(i, row)| {
                (
                    i as isize - (self.lines_above.len() - above_start) as isize,
                    row,
                )
            });
        let visible = self
            .viewport
            .range(first..end)
            .enumerate()
            .map(|(i, row)| ((first + i) as isize, row));
        let below = self
            .lines_below
            .iter()
            .take_while(|row| end == self.viewport.len() && !row.is_canonical)
            .enumerate()
            .map(|(i, row)| ((end + i) as isize, row));
        let haystack = Haystack::from_rows(above.chain(visible).chain(below));
        regex
            .find_iter(&haystack.text)
            .filter(|m| {
                self.search_results
                    .accepts_match(&haystack.text, m.start(), m.end())
            })
            .filter_map(|m| haystack.selection(m.start(), m.end()))
            .filter(|sel| sel.end.line() >= 0 && sel.start.line() < self.viewport.len() as isize)
            .collect()
    }

    /// Update visible Find highlights after a one-row scroll without rescanning every line.
    pub(super) fn find_after_scroll(&mut self, direction: SearchDirection) -> bool {
        if self.search_results.is_multiline_find() {
            // Multiline navigation targets indexed matches, not newly introduced highlights.
            self.multiline_after_scroll(direction);
            return false;
        }
        let toward_older = matches!(direction, SearchDirection::Up);
        let Some(last) = self.viewport.len().checked_sub(1) else {
            return false;
        };
        let shift = |selection: &mut Selection| {
            if toward_older {
                selection.move_down(1);
            } else {
                selection.move_up(1);
            }
        };
        self.search_results.selections.iter_mut().for_each(shift);
        self.search_results
            .adjust_selections_to_moved_viewport(last + 1);
        let incoming = self.find_line_matches(if toward_older { 0 } else { last });
        let mut found = false;
        for selection in incoming {
            if !self.search_results.selections.contains(&selection) {
                self.search_results.selections.push(selection);
                found = true;
            }
        }
        if found {
            self.search_results
                .selections
                .sort_by_key(|sel| (sel.start.line(), sel.start.column()));
        }
        self.search_results
            .update_active_after_scroll(last + 1, shift);
        found
    }

    /// Flip the current case default. In Find, keep that choice until this session ends.
    pub fn toggle_search_case_sensitivity(&mut self) {
        if self.search_results.is_find() {
            self.search_results.find_case_insensitive_override =
                Some(!self.search_results.find_case_insensitive());
            self.search_results.compile_find();
        } else {
            self.search_results.case_insensitive = !self.search_results.case_insensitive;
        }
        self.refresh_find_count();
        for line in self.search_results.selections.drain(..) {
            repaint_search_match(&mut self.output_buffer, &line, self.height);
        }
        self.search_viewport();
        // Maybe the selection we had is now gone
        self.search_results.unset_active_selection_if_nonexistent();
    }

    pub fn toggle_search_wrap(&mut self) {
        self.search_results.wrap_search = !self.search_results.wrap_search;
    }

    pub fn toggle_search_whole_words(&mut self) {
        self.search_results.whole_word_only = !self.search_results.whole_word_only;
        self.refresh_find_count();
        for line in self.search_results.selections.drain(..) {
            repaint_search_match(&mut self.output_buffer, &line, self.height);
        }
        self.search_results.active = None;
        self.search_viewport();
        // Maybe the selection we had is now gone
        self.search_results.unset_active_selection_if_nonexistent();
    }

    fn refresh_find_count(&mut self) {
        if self.search_results.is_multiline_find() {
            // search_viewport will rebuild the shared index and its count together.
            return;
        }
        self.search_results.match_count = self
            .search_results
            .regex
            .as_ref()
            .map(|_| self.count_find_matches());
    }

    fn search_scrollbuffer(&mut self, dir: SearchDirection) {
        if self.search_results.is_multiline_find() {
            self.search_multiline(dir);
            return;
        }
        if matches!(
            self.search_results.status(),
            Some(SearchStatus::InvalidRegex | SearchStatus::MatchCount(0))
        ) || self.search_results.needle.is_empty()
        {
            return;
        }
        self.reveal_offscreen_search_match();
        let first_sel = self.search_results.selections.first();
        let last_sel = self.search_results.selections.last();

        let search_viewport_for_the_first_time =
            self.search_results.active.is_none() && !self.search_results.selections.is_empty();

        // We are not at the end yet, so we can iterate to the next search-result within the current viewport
        let search_viewport_again = !self.search_results.selections.is_empty()
            && self.search_results.active.is_some()
            && match dir {
                SearchDirection::Up => self.search_results.active.as_ref() != first_sel,
                SearchDirection::Down => self.search_results.active.as_ref() != last_sel,
            };

        if search_viewport_for_the_first_time || search_viewport_again {
            // We can stay in the viewport and just move the active selection
            self.search_viewport_again(search_viewport_for_the_first_time, dir);
        } else {
            // Need to move the viewport
            let found_something = self.search_viewport_move(dir);

            // We haven't found anything, but we are allowed to wrap around
            if !found_something && self.search_results.wrap_search {
                self.search_viewport_wrap(dir);
            }
        }
        // Navigation may have pushed the previous match offscreen while looking for a new one.
        self.search_results.offscreen_active = None;
        // Reaching the live end during navigation must not unfreeze output while there is
        // an active match. Find also keeps its counted buffer stable without a visible match.
        self.is_scrolled |= self.search_results.is_find() || self.search_results.active.is_some();
    }

    /// Match navigation continues from the selected match, not the page being browsed.
    fn reveal_offscreen_search_match(&mut self) {
        while let Some(selection) = self.search_results.offscreen_active {
            if selection.start.line() < 0 {
                self.scroll_up_one_line();
            } else {
                self.scroll_down_one_line();
            }
            if self.search_results.offscreen_active == Some(selection) {
                // The viewport hit an edge before the match returned (e.g. it was evicted).
                self.search_results.offscreen_active = None;
                break;
            }
        }
    }

    fn search_viewport_again(
        &mut self,
        search_viewport_for_the_first_time: bool,
        dir: SearchDirection,
    ) {
        let new_active = match dir {
            SearchDirection::Up => self.search_results.selections.last().cloned().unwrap(),
            SearchDirection::Down => self.search_results.selections.first().cloned().unwrap(),
        };
        // We can stay in the viewport and just move the active selection
        let active_idx = self.search_results.active.get_or_insert(new_active);
        repaint_search_match(&mut self.output_buffer, active_idx, self.height);
        if !search_viewport_for_the_first_time {
            match dir {
                SearchDirection::Up => self.search_results.move_active_selection_to_prev(),
                SearchDirection::Down => self.search_results.move_active_selection_to_next(),
            };
            if let Some(new_active) = self.search_results.active {
                repaint_search_match(&mut self.output_buffer, &new_active, self.height);
            }
        }
    }

    /// Return whether a one-row scroll found a match, or None if the viewport did not move.
    fn scroll_search_step(&mut self, dir: SearchDirection) -> Option<bool> {
        let before = self.lines_below.len();
        let found = match dir {
            SearchDirection::Up => self.scroll_up_one_line(),
            SearchDirection::Down => self.scroll_down_one_line(),
        };
        (self.lines_below.len() != before).then_some(found)
    }

    fn search_viewport_move(&mut self, dir: SearchDirection) -> bool {
        // We need to move the viewport
        let mut rows = 0;
        let mut found_something = false;

        // We might loose the current selection, if we can't find anything
        let current_active_selection = self.search_results.active;
        while !found_something {
            let Some(found) = self.scroll_search_step(dir) else {
                break;
            };
            found_something = found;
            rows += 1;
        }

        if found_something {
            self.search_adjust_to_new_selection(dir);
        } else {
            // We didn't find something, so we scroll back to the start
            for _ in 0..rows {
                match dir {
                    SearchDirection::Up => self.scroll_down_one_line(),
                    SearchDirection::Down => self.scroll_up_one_line(),
                };
            }
            self.search_results.active = current_active_selection;
        }
        found_something
    }

    fn search_adjust_to_new_selection(&mut self, dir: SearchDirection) {
        match dir {
            SearchDirection::Up => {
                self.search_results.move_active_selection_to_prev();
            },
            SearchDirection::Down => {
                // We may need to scroll a bit further, because we are at the beginning of the
                // search result, but the end might be invisible
                if let Some(last) = self.search_results.selections.last() {
                    let distance = (last.end.line() - last.start.line()) as usize;
                    if distance < self.height {
                        for _ in 0..distance {
                            self.scroll_down_one_line();
                        }
                    }
                }
                self.search_results.move_active_selection_to_next();
            },
        }
        self.output_buffer.update_all_lines();
    }

    fn search_viewport_wrap(&mut self, dir: SearchDirection) {
        // We might loose the current selection, if we can't find anything
        let current_active_selection = self.search_results.active;
        // Go to the opposite end (bottom when searching up and top when searching down).
        let opposite = match dir {
            SearchDirection::Up => SearchDirection::Down,
            SearchDirection::Down => SearchDirection::Up,
        };
        let mut rows = 0;
        while self.scroll_search_step(opposite).is_some() {
            rows += 1;
        }

        // We are at the bottom or top. Maybe we found already something there
        // If not, scroll back again, until we find something
        let mut found_something = match dir {
            SearchDirection::Up => self.search_results.selections.last().is_some(),
            SearchDirection::Down => self.search_results.selections.first().is_some(),
        };

        // Only scan as far as the original viewport. The rest was already searched.
        while rows > 0 && !found_something {
            let Some(found) = self.scroll_search_step(dir) else {
                break;
            };
            found_something = found;
            rows -= 1;
        }
        if found_something {
            self.search_results.active = match dir {
                SearchDirection::Up => self.search_results.selections.last().cloned(),
                SearchDirection::Down => {
                    // We need to scroll until the found item is at the top
                    if let Some(first) = self.search_results.selections.first() {
                        for _ in 0..first.start.line() {
                            self.scroll_down_one_line();
                        }
                    }
                    self.search_results.selections.first().cloned()
                },
            };
            self.output_buffer.update_all_lines();
        } else {
            // We didn't find anything, so we reset the old active selection
            self.search_results.active = current_active_selection;
        }
    }
}
