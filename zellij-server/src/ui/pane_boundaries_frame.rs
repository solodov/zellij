use crate::output::CharacterChunk;
use crate::panes::grid::{SEARCH_MATCH_BACKGROUND, SEARCH_MATCH_FOREGROUND};
use crate::panes::{
    AnsiCode, CharacterStyles, RcCharacterStyles, SearchStatus, TerminalCharacter,
    EMPTY_TERMINAL_CHARACTER,
};
use crate::tab::GuestChoiceIndicator;
use crate::ui::border_glyphs::{self, Corner};
use crate::ui::boundaries::boundary_type;
use crate::ui::hint_text::{
    exit_code_segments, hover_segments, rerun_segments, resize_segments, HintExitStatus, HintLevel,
    HintSegment, HintTier,
};
use crate::ClientId;
use zellij_utils::data::{
    client_slot_to_colors, BorderStyle, InputMode, LineStyle, PaletteColor, Style,
};
use zellij_utils::errors::prelude::*;
use zellij_utils::pane_size::{Offset, PaneGeom, Viewport};
use zellij_utils::position::Position;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use zellij_utils::graphemes;

fn styled_characters(
    characters: &str,
    style_character: impl Fn(&mut CharacterStyles),
) -> Vec<TerminalCharacter> {
    let mut styles = RcCharacterStyles::reset();
    styles.update(|styles| style_character(styles));
    if characters.is_ascii() {
        return characters
            .chars()
            .map(|character| TerminalCharacter::new_styled(character, styles.clone()))
            .collect();
    }
    graphemes::clusters(characters)
        .filter(|(_, width)| *width > 0)
        .filter_map(|(cluster, width)| {
            TerminalCharacter::from_cluster(cluster, width, styles.clone())
        })
        .collect()
}

fn foreground_color(characters: &str, color: Option<PaletteColor>) -> Vec<TerminalCharacter> {
    styled_characters(characters, |styles| {
        styles.bold = Some(AnsiCode::On);
        if let Some(palette_color) = color {
            styles.foreground = Some(AnsiCode::from(palette_color));
        }
    })
}

fn dimmed_foreground_color(
    characters: &str,
    color: Option<PaletteColor>,
) -> Vec<TerminalCharacter> {
    styled_characters(characters, |styles| {
        styles.dim = Some(AnsiCode::On);
        if let Some(palette_color) = color {
            styles.foreground = Some(AnsiCode::from(palette_color));
        }
    })
}

fn background_color(characters: &str, color: Option<PaletteColor>) -> Vec<TerminalCharacter> {
    styled_characters(characters, |styles| {
        if let Some(palette_color) = color {
            styles.background = Some(AnsiCode::from(palette_color));
            styles.bold(Some(AnsiCode::On));
        }
    })
}

pub(crate) const ATTENTION_BACKGROUND: AnsiCode = AnsiCode::RgbCode((0xff, 0xf0, 0xb3));
pub(crate) const ATTENTION_FOREGROUND: AnsiCode = AnsiCode::RgbCode((0x6b, 0x4f, 0x00));

/// Recolor a title without changing its text, geometry, or selection styling.
pub(crate) fn apply_attention_colors(styles: &mut CharacterStyles) {
    styles.background = Some(ATTENTION_BACKGROUND);
    styles.foreground = Some(ATTENTION_FOREGROUND);
}

const ACME_TITLE_BACKGROUND: AnsiCode = AnsiCode::RgbCode((0xdd, 0xf7, 0xff));
const ACME_ACTIVE_TITLE_FOREGROUND: AnsiCode = AnsiCode::RgbCode((0x1f, 0x5b, 0x6a));
const ACME_INACTIVE_TITLE_FOREGROUND: AnsiCode = AnsiCode::RgbCode((0x4a, 0x74, 0x80));
const MODE_TITLE_BACKGROUND: AnsiCode = AnsiCode::RgbCode((0xfb, 0xeb, 0xea));
const ACTIVE_MODE_TITLE_FOREGROUND: AnsiCode = AnsiCode::RgbCode((0xaf, 0x62, 0x60));
const INACTIVE_MODE_TITLE_FOREGROUND: AnsiCode = AnsiCode::RgbCode((0xde, 0x97, 0x95));
pub(crate) const ACME_COMMAND_BACKGROUND: AnsiCode = AnsiCode::RgbCode((0xe1, 0xea, 0xff));
pub(crate) const ACME_COMMAND_FOREGROUND: AnsiCode = AnsiCode::RgbCode((0x30, 0x4c, 0x83));
pub(crate) const ACME_INACTIVE_COMMAND_FOREGROUND: AnsiCode = AnsiCode::RgbCode((0x54, 0x6a, 0x92));
const ACME_ACTIVE_TITLE_BUTTON: char = '■';
const ACME_INACTIVE_TITLE_BUTTON: char = '□';
const ACME_WRAP_ENABLED_INDICATOR: char = '↩';
const ACME_WRAP_DISABLED_INDICATOR: char = '→';
const FIND_LABEL_FOREGROUND: AnsiCode = AnsiCode::RgbCode((0x75, 0x61, 0x89));
pub(crate) const TITLE_EDIT_CARET: &str = "▏";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaneTitleMode {
    #[default]
    Normal,
    Scroll,
    Search,
    Command(&'static str),
}

/// Identify the modes where keys are interpreted as Zellij commands, not text or scrolling.
pub(crate) fn acme_command_mode_label(mode: InputMode) -> Option<&'static str> {
    match mode {
        InputMode::Tmux => Some("command"),
        InputMode::Pane => Some("pane"),
        InputMode::Tab => Some("tab"),
        InputMode::Resize => Some("resize"),
        InputMode::Move => Some("move"),
        InputMode::Session => Some("session"),
        _ => None,
    }
}

impl PaneTitleMode {
    /// Return the title background and foreground. Search uses the same lavender as its matches.
    fn colors(self, is_main_client: bool) -> (AnsiCode, AnsiCode) {
        match self {
            Self::Normal if is_main_client => (ACME_TITLE_BACKGROUND, ACME_ACTIVE_TITLE_FOREGROUND),
            Self::Normal => (ACME_TITLE_BACKGROUND, ACME_INACTIVE_TITLE_FOREGROUND),
            Self::Scroll if is_main_client => (MODE_TITLE_BACKGROUND, ACTIVE_MODE_TITLE_FOREGROUND),
            Self::Scroll => (MODE_TITLE_BACKGROUND, INACTIVE_MODE_TITLE_FOREGROUND),
            Self::Search => (SEARCH_MATCH_BACKGROUND, SEARCH_MATCH_FOREGROUND),
            Self::Command(_) => (ACME_COMMAND_BACKGROUND, ACME_COMMAND_FOREGROUND),
        }
    }
}

/// Render the Acme title and its controls using one mode palette.
pub(crate) fn render_acme_title_line_for_pane(
    title: &str,
    width: usize,
    is_main_client: bool,
    title_mode: PaneTitleMode,
    find_query: Option<(&str, Option<SearchStatus>)>,
    title_status: PaneTitleStatus,
    status_trailing_spaces: usize,
) -> Vec<TerminalCharacter> {
    let title_style = acme_title_style(is_main_client, title_mode);
    let mut button_style = title_style.clone();
    button_style.update(|styles| styles.bold = Some(AnsiCode::Reset));
    let wrap_style = title_status.display_wrap_enabled.map(|_| {
        let mut styles = title_style.clone();
        styles.update(|styles| {
            styles.bold = Some(AnsiCode::On);
            styles.dim = Some(AnsiCode::Reset);
        });
        styles
    });
    let status_width = if title_status.display_wrap_enabled.is_some() {
        pane_title_wrap_indicator_column(width, status_trailing_spaces)
            .map(|column| width - column)
            .unwrap_or(0)
    } else {
        title_status
            .spinner
            .map(|status| 1 + status.width().unwrap_or(0) + status_trailing_spaces)
            .filter(|status_width| *status_width <= width)
            .unwrap_or(0)
    };
    let title_width = width.saturating_sub(status_width);
    let mut line = vec![];
    let mut used_width = 0;
    let append_character = |line: &mut Vec<TerminalCharacter>,
                            used_width: &mut usize,
                            character: char,
                            style: &RcCharacterStyles,
                            max_width: usize| {
        let character_width = character.width().unwrap_or(0);
        if *used_width + character_width > max_width {
            return false;
        }
        line.push(TerminalCharacter::new_styled(character, style.clone()));
        *used_width += character_width;
        true
    };

    let title_button = if is_main_client {
        ACME_ACTIVE_TITLE_BUTTON
    } else {
        ACME_INACTIVE_TITLE_BUTTON
    };
    append_character(&mut line, &mut used_width, ' ', &title_style, title_width);
    append_character(
        &mut line,
        &mut used_width,
        title_button,
        &button_style,
        title_width,
    );
    append_character(&mut line, &mut used_width, ' ', &title_style, title_width);
    let available = title_width - used_width;
    used_width += match (find_query, title_mode) {
        (Some((query, status)), _) => {
            append_find_prompt(&mut line, query, status, &title_style, available)
        },
        (None, PaneTitleMode::Command(label)) => {
            append_command_title(&mut line, title, label, &title_style, available)
        },
        _ => append_title_text(&mut line, title, &title_style, available),
    };
    append_character(&mut line, &mut used_width, ' ', &title_style, title_width);

    while used_width < title_width {
        line.push(TerminalCharacter::new_styled(' ', title_style.clone()));
        used_width += 1;
    }
    if status_width > 0 {
        if let Some(wrap_style) = wrap_style {
            let indicator = if title_status.display_wrap_enabled == Some(true) {
                ACME_WRAP_ENABLED_INDICATOR
            } else {
                ACME_WRAP_DISABLED_INDICATOR
            };
            line.push(TerminalCharacter::new_styled(indicator, wrap_style));
            line.push(TerminalCharacter::new_styled(' ', title_style.clone()));
            line.push(TerminalCharacter::new_styled(
                title_status.spinner.unwrap_or(' '),
                button_style,
            ));
        } else if let Some(status) = title_status.spinner {
            line.push(TerminalCharacter::new_styled(' ', title_style.clone()));
            line.push(TerminalCharacter::new_styled(status, button_style));
        }
        for _ in 0..status_trailing_spaces {
            line.push(TerminalCharacter::new_styled(' ', title_style.clone()));
        }
    }
    line
}

/// Append the command label after the title when both fit. In very narrow panes the
/// color alone signals command mode, so the label never takes the last title cell.
fn append_command_title(
    line: &mut Vec<TerminalCharacter>,
    title: &str,
    label: &str,
    style: &RcCharacterStyles,
    available: usize,
) -> usize {
    const SEPARATOR: &str = "  ";
    let suffix_width = SEPARATOR.len() + label.len();
    if available <= suffix_width || title.is_empty() {
        return append_title_text(line, title, style, available);
    }
    let title_width = available - suffix_width;
    let title = graphemes::truncate_end(title, title_width, "…");
    let mut used = append_title_text(line, &title, style, title_width);
    used += append_title_text(line, SEPARATOR, style, available - used);
    let mut label_style = style.clone();
    label_style.update(|styles| styles.bold = Some(AnsiCode::Reset));
    used + append_title_text(line, label, &label_style, available - used)
}

/// Append styled whole graphemes that fit in the available columns, returning the width used.
pub(crate) fn append_title_text(
    line: &mut Vec<TerminalCharacter>,
    text: &str,
    style: &RcCharacterStyles,
    available: usize,
) -> usize {
    let mut used = 0;
    for (cluster, width) in graphemes::clusters(text) {
        if used + width > available {
            break;
        }
        if width > 0 {
            if let Some(cell) = TerminalCharacter::from_cluster(cluster, width, style.clone()) {
                line.push(cell);
                used += width;
            }
        }
    }
    used
}

/// Style the query and caret separately from their label and status, reserving space before truncation.
fn append_find_prompt(
    line: &mut Vec<TerminalCharacter>,
    query: &str,
    status: Option<SearchStatus>,
    query_style: &RcCharacterStyles,
    width: usize,
) -> usize {
    const LABEL: &str = "find: ";
    let Some(query_width) = width.checked_sub(1) else {
        return 0;
    };
    let suffix = status.map_or_else(String::new, |status| {
        let full = format!("  {}", status.label());
        if full.len() + LABEL.len() < query_width {
            full
        } else {
            // Keep the status beside the caret in narrow panes without crowding out the query.
            let compact = match status {
                SearchStatus::MatchCount(count) => format!(" {count}"),
                SearchStatus::InvalidRegex => " !".to_owned(),
            };
            if compact.len() < query_width {
                compact
            } else {
                String::new()
            }
        }
    });
    let available = query_width - suffix.len();
    let label = if available >= LABEL.len() { LABEL } else { "" };
    let text = graphemes::truncate_start(query, available - label.len(), "…");
    let mut label_style = query_style.clone();
    label_style.update(|styles| {
        styles.foreground = Some(FIND_LABEL_FOREGROUND);
        styles.bold = Some(AnsiCode::Reset);
    });
    let mut used = append_title_text(line, label, &label_style, width);
    used += append_title_text(line, &text, query_style, width - used);
    used += append_title_text(line, TITLE_EDIT_CARET, query_style, width - used);
    used + append_title_text(line, &suffix, &label_style, width - used)
}

fn acme_title_style(is_main_client: bool, title_mode: PaneTitleMode) -> RcCharacterStyles {
    let (background, foreground) = title_mode.colors(is_main_client);
    let mut styles = RcCharacterStyles::reset();
    styles.update(|styles| {
        styles.background = Some(background);
        styles.foreground = Some(foreground);
        styles.underline = Some(AnsiCode::Underline(None));
        styles.bold = Some(if is_main_client {
            AnsiCode::On
        } else {
            AnsiCode::Reset
        });
    });
    styles
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ExitStatus {
    Code(i32),
    Exited,
}

#[derive(Clone, PartialEq)]
pub struct StackListEntry {
    pub width: usize,
    pub label: String,
    pub is_selected: bool,
    pub is_emphasized: bool,
    pub stack_is_focused: bool,
    pub is_in_row: bool,
}

impl StackListEntry {
    const SELECTION_MARKER: &'static str = "> ";
    const CORNER_PADDING: usize = 1;
    pub const OVERHEAD: usize = Self::SELECTION_MARKER.len() + 2 * (1 + Self::CORNER_PADDING);
    pub const ROW_PADDING: usize = 1;
    pub const ROW_OVERHEAD: usize = 2 * Self::ROW_PADDING;
}

pub fn stack_list_row_filler(
    text: &str,
    style: &Style,
    stack_is_focused: bool,
) -> Vec<TerminalCharacter> {
    let color = style.colors.frame_unselected.map(|frame| frame.base);
    if stack_is_focused {
        styled_characters(text, |styles| {
            if let Some(palette_color) = color {
                styles.foreground = Some(AnsiCode::from(palette_color));
            }
        })
    } else {
        dimmed_foreground_color(text, color)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaneTitleStatus {
    pub display_wrap_enabled: Option<bool>,
    pub spinner: Option<char>,
}

pub(crate) fn pane_title_wrap_indicator_column(
    title_width: usize,
    status_trailing_spaces: usize,
) -> Option<usize> {
    let status_width = 3 + status_trailing_spaces; // w, spacer, spinner slot
    title_width.checked_sub(status_width)
}

pub struct FrameParams {
    pub focused_client: Option<ClientId>,
    pub is_main_client: bool, // more accurately: is_focused_for_main_client
    pub other_focused_clients: Vec<ClientId>,
    pub other_focused_client_slots: Vec<usize>,
    pub style: Style,
    pub border_style: BorderStyle,
    pub color: Option<PaletteColor>,
    pub other_cursors_exist_in_session: bool,
    pub pane_is_stacked_under: bool,
    pub pane_is_stacked_over: bool,
    pub pane_is_stacked: bool,
    pub should_draw_pane_frames: bool,
    pub frameless_title_fills_width: bool,
    pub frameless_title_on_previous_line: bool,
    pub acme_title: bool,
    pub title_mode: PaneTitleMode,
    pub title_status: PaneTitleStatus,
    pub force_render: bool,
    pub pane_is_floating: bool,
    pub content_offset: Offset,
    pub mouse_is_hovering_over_pane: bool,
    pub pane_is_selectable: bool,
    pub show_help_text: bool,
    pub highlight_tooltip: Option<String>,
    pub omit_title: bool,
    pub frame_geom_override: Option<PaneGeom>,
    pub stack_list_entry: Option<StackListEntry>,
    pub blank_title: bool,
    pub mouse_scroll_resize: bool,
    pub mouse_hover_tips: bool,
    pub dimmed: bool,
    pub guest_choice_indicator: Option<GuestChoiceIndicator>,
}

#[derive(Default, PartialEq)]
pub struct PaneFrame {
    pub geom: Viewport,
    pub title: String,
    pub scroll_position: (usize, usize), // (position, length)
    pub style: Style,
    pub border_style: BorderStyle,
    pub color: Option<PaletteColor>,
    pub focused_client: Option<ClientId>,
    pub is_main_client: bool,
    pub other_cursors_exist_in_session: bool,
    pub other_focused_clients: Vec<ClientId>,
    pub other_focused_client_slots: Vec<usize>,
    exit_status: Option<ExitStatus>,
    is_first_run: bool,
    pane_is_stacked_over: bool,
    pane_is_stacked_under: bool,
    pane_is_stacked: bool,
    should_draw_pane_frames: bool,
    frameless_title_fills_width: bool,
    frameless_title_on_previous_line: bool,
    acme_title: bool,
    title_mode: PaneTitleMode,
    title_status: PaneTitleStatus,
    find_query: Option<(String, Option<SearchStatus>)>,
    is_pinned: bool,
    is_floating: bool,
    content_offset: Offset,
    mouse_is_hovering_over_pane: bool,
    is_selectable: bool,
    show_help_text: bool,
    highlight_tooltip: Option<String>,
    omit_title: bool,
    stack_list_entry: Option<StackListEntry>,
    color_override: Option<PaletteColor>,
    has_attention: bool,
    mouse_scroll_resize: bool,
    mouse_hover_tips: bool,
    dimmed: bool,
    guest_choice_indicator: Option<GuestChoiceIndicator>,
    attention_marker: Option<FrameAttentionMarker>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameAttentionMarker {
    pub text: String,
    pub color: Option<PaletteColor>,
    pub dim: bool,
}

impl PaneFrame {
    pub fn new(
        geom: Viewport,
        scroll_position: (usize, usize),
        main_title: String,
        frame_params: FrameParams,
    ) -> Self {
        PaneFrame {
            geom,
            title: main_title,
            scroll_position,
            style: frame_params.style,
            border_style: frame_params.border_style,
            color: frame_params.color,
            focused_client: frame_params.focused_client,
            is_main_client: frame_params.is_main_client,
            other_focused_clients: frame_params.other_focused_clients,
            other_focused_client_slots: frame_params.other_focused_client_slots,
            other_cursors_exist_in_session: frame_params.other_cursors_exist_in_session,
            exit_status: None,
            is_first_run: false,
            pane_is_stacked_over: frame_params.pane_is_stacked_over,
            pane_is_stacked_under: frame_params.pane_is_stacked_under,
            pane_is_stacked: frame_params.pane_is_stacked,
            should_draw_pane_frames: frame_params.should_draw_pane_frames,
            frameless_title_fills_width: frame_params.frameless_title_fills_width,
            frameless_title_on_previous_line: frame_params.frameless_title_on_previous_line,
            acme_title: frame_params.acme_title,
            title_mode: frame_params.title_mode,
            title_status: frame_params.title_status,
            find_query: None,
            is_pinned: false,
            is_floating: frame_params.pane_is_floating,
            content_offset: frame_params.content_offset,
            mouse_is_hovering_over_pane: frame_params.mouse_is_hovering_over_pane,
            is_selectable: frame_params.pane_is_selectable,
            show_help_text: frame_params.show_help_text,
            highlight_tooltip: frame_params.highlight_tooltip,
            omit_title: frame_params.omit_title,
            stack_list_entry: frame_params.stack_list_entry,
            color_override: None,
            has_attention: false,
            mouse_scroll_resize: frame_params.mouse_scroll_resize,
            mouse_hover_tips: frame_params.mouse_hover_tips,
            dimmed: frame_params.dimmed,
            guest_choice_indicator: frame_params.guest_choice_indicator,
            attention_marker: None,
        }
    }
    pub fn omits_title(&self) -> bool {
        self.omit_title
    }
    pub fn set_attention_marker(&mut self, marker: Option<FrameAttentionMarker>) {
        self.attention_marker = marker;
    }
    pub fn is_pinned(mut self, is_pinned: bool) -> Self {
        self.is_pinned = is_pinned;
        self
    }
    /// Highlight only the title while an application notification is unacknowledged.
    pub fn with_attention(mut self, has_attention: bool) -> Self {
        self.has_attention = has_attention;
        self
    }
    /// Replace the title with the editable query and its inline status.
    pub(crate) fn with_find_query(
        mut self,
        query: Option<&str>,
        status: Option<SearchStatus>,
    ) -> Self {
        self.find_query = query.map(|query| (query.to_owned(), status));
        self
    }
    pub fn add_exit_status(&mut self, exit_status: Option<i32>) {
        self.exit_status = match exit_status {
            Some(exit_status) => Some(ExitStatus::Code(exit_status)),
            None => Some(ExitStatus::Exited),
        };
    }
    pub fn indicate_first_run(&mut self) {
        self.is_first_run = true;
    }
    pub fn override_color(&mut self, color: PaletteColor) {
        self.color = Some(color);
        self.color_override = Some(color);
    }
    fn client_cursor(&self, display_slot: usize) -> Vec<TerminalCharacter> {
        let color = client_slot_to_colors(display_slot, self.style.colors.multiplayer_user_colors);
        background_color(" ", color.map(|c| c.0))
    }
    fn top_horizontal(&self) -> &'static str {
        border_glyphs::horizontal(self.border_style.top)
    }
    fn bottom_horizontal(&self) -> &'static str {
        border_glyphs::horizontal(self.border_style.bottom)
    }
    fn left_vertical(&self) -> &'static str {
        border_glyphs::vertical(self.border_style.left)
    }
    fn right_vertical(&self) -> &'static str {
        border_glyphs::vertical(self.border_style.right)
    }
    fn title_separator_left(&self) -> &'static str {
        border_glyphs::title_separator_left(self.border_style.top)
    }
    fn title_separator_right(&self) -> &'static str {
        border_glyphs::title_separator_right(self.border_style.top)
    }
    fn horizontal_style_of_corner(&self, corner: Corner) -> LineStyle {
        match corner {
            Corner::TopLeft | Corner::TopRight => self.border_style.top,
            Corner::BottomLeft | Corner::BottomRight => self.border_style.bottom,
        }
    }
    fn vertical_style_of_corner(&self, corner: Corner) -> LineStyle {
        match corner {
            Corner::TopLeft | Corner::BottomLeft => self.border_style.left,
            Corner::TopRight | Corner::BottomRight => self.border_style.right,
        }
    }
    /// A scrolled viewport gets scroll colors unless an active search takes precedence.
    fn effective_title_mode(&self) -> PaneTitleMode {
        match self.title_mode {
            PaneTitleMode::Normal if self.scroll_position.0 > 0 => PaneTitleMode::Scroll,
            mode => mode,
        }
    }
    fn title_line_characters(&self, characters: &str) -> Vec<TerminalCharacter> {
        let mode = self.effective_title_mode();
        if mode != PaneTitleMode::Normal {
            let (background, foreground) = mode.colors(self.is_main_client);
            let bold = if self.is_main_client {
                AnsiCode::On
            } else {
                AnsiCode::Reset
            };
            styled_characters(characters, |styles| {
                styles.background = Some(background);
                styles.foreground = Some(foreground);
                styles.bold = Some(bold);
            })
        } else {
            foreground_color(characters, self.color)
        }
    }
    fn pane_title_characters(&self, characters: &str) -> Vec<TerminalCharacter> {
        self.title_line_characters(characters)
    }
    fn highlight_title_line(
        &self,
        mut title_line: Vec<TerminalCharacter>,
    ) -> Vec<TerminalCharacter> {
        if self.has_attention {
            for character in &mut title_line {
                character.styles.update(apply_attention_colors);
            }
        } else {
            let mode = self.effective_title_mode();
            if mode != PaneTitleMode::Normal {
                let (background, _) = mode.colors(self.is_main_client);
                for character in &mut title_line {
                    character
                        .styles
                        .update(|styles| styles.background = Some(background));
                }
            }
        }
        title_line
    }
    fn get_corner(&self, corner: &'static str) -> &'static str {
        if !self.should_draw_pane_frames
            && (corner == boundary_type::TOP_LEFT || corner == boundary_type::TOP_RIGHT)
        {
            return self.top_horizontal();
        }
        let style_corner = match corner {
            boundary_type::TOP_LEFT => Corner::TopLeft,
            boundary_type::TOP_RIGHT => Corner::TopRight,
            boundary_type::BOTTOM_LEFT => Corner::BottomLeft,
            _ => Corner::BottomRight,
        };
        let shape_corner = if self.pane_is_stacked_under {
            match style_corner {
                Corner::TopRight => Corner::BottomRight,
                Corner::TopLeft => Corner::BottomLeft,
                other => other,
            }
        } else {
            style_corner
        };
        border_glyphs::corner(
            shape_corner,
            self.horizontal_style_of_corner(style_corner),
            self.vertical_style_of_corner(style_corner),
            self.border_style.rounded_corners,
        )
    }
    fn render_title_right_side(
        &self,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        self.render_title_right_side_inner(max_length)
    }
    fn render_title_right_side_inner(
        &self,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        // string and length because of color
        let has_scroll = self.scroll_position.0 > 0 || self.scroll_position.1 > 0;
        if has_scroll && self.is_selectable {
            // TODO: don't show SCROLL at all for plugins
            let pin_indication = if self.is_floating && self.is_selectable {
                self.render_pinned_indication(max_length)
            } else {
                None
            }; // no pin indication for tiled panes
            let space_for_scroll_indication = pin_indication
                .as_ref()
                .map(|(_, length)| max_length.saturating_sub(*length + 1))
                .unwrap_or(max_length);
            let scroll_indication = self.render_scroll_indication(space_for_scroll_indication);
            match (pin_indication, scroll_indication) {
                (
                    Some((mut pin_indication, pin_indication_len)),
                    Some((mut scroll_indication, scroll_indication_len)),
                ) => {
                    let mut characters: Vec<_> = scroll_indication.drain(..).collect();
                    let mut separator = self.title_line_characters("|");
                    characters.append(&mut separator);
                    characters.append(&mut pin_indication);
                    Some((characters, pin_indication_len + scroll_indication_len + 1))
                },
                (Some(pin_indication), None) => Some(pin_indication),
                (None, Some(scroll_indication)) => Some(scroll_indication),
                _ => None,
            }
        } else if self.is_floating && self.is_selectable {
            self.render_pinned_indication(max_length)
        } else {
            None
        }
    }
    fn render_scroll_indication(
        &self,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        let prefix = " SCROLL: ";
        let full_indication = format!(" {}/{} ", self.scroll_position.0, self.scroll_position.1);
        let short_indication = format!(" {} ", self.scroll_position.0);
        let full_indication_len = full_indication.chars().count();
        let short_indication_len = short_indication.chars().count();
        let prefix_len = prefix.chars().count();
        if prefix_len + full_indication_len <= max_length {
            Some((
                self.title_line_characters(&format!("{}{}", prefix, full_indication)),
                prefix_len + full_indication_len,
            ))
        } else if full_indication_len <= max_length {
            Some((
                self.title_line_characters(&full_indication),
                full_indication_len,
            ))
        } else if short_indication_len <= max_length {
            Some((
                self.title_line_characters(&short_indication),
                short_indication_len,
            ))
        } else {
            None
        }
    }
    fn render_pinned_indication(
        &self,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        let is_checked = if self.is_pinned { '+' } else { ' ' };
        let full_indication = format!(" PIN [{}] ", is_checked);
        let full_indication_len = full_indication.chars().count();
        if full_indication_len <= max_length {
            Some((
                self.title_line_characters(&full_indication),
                full_indication_len,
            ))
        } else {
            None
        }
    }
    fn render_my_focus(&self, max_length: usize) -> Option<(Vec<TerminalCharacter>, usize)> {
        let mut left_separator = foreground_color(self.title_separator_left(), self.color);
        let mut right_separator = foreground_color(self.title_separator_right(), self.color);
        let full_indication_text = "MY FOCUS";
        let mut full_indication = vec![];
        full_indication.append(&mut left_separator);
        full_indication.push(EMPTY_TERMINAL_CHARACTER);
        full_indication.append(&mut foreground_color(full_indication_text, self.color));
        full_indication.push(EMPTY_TERMINAL_CHARACTER);
        full_indication.append(&mut right_separator);
        let full_indication_len = full_indication_text.width() + 4; // 2 for separators 2 for padding
        let short_indication_text = "ME";
        let mut short_indication = vec![];
        short_indication.append(&mut left_separator);
        short_indication.push(EMPTY_TERMINAL_CHARACTER);
        short_indication.append(&mut foreground_color(short_indication_text, self.color));
        short_indication.push(EMPTY_TERMINAL_CHARACTER);
        short_indication.append(&mut right_separator);
        let short_indication_len = short_indication_text.width() + 4; // 2 for separators 2 for padding
        if full_indication_len <= max_length {
            Some((full_indication, full_indication_len))
        } else if short_indication_len <= max_length {
            Some((short_indication, short_indication_len))
        } else {
            None
        }
    }
    fn render_my_and_others_focus(
        &self,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        let mut left_separator = foreground_color(self.title_separator_left(), self.color);
        let mut right_separator = foreground_color(self.title_separator_right(), self.color);
        let full_indication_text = "MY FOCUS AND:";
        let short_indication_text = "+";
        let mut full_indication = foreground_color(full_indication_text, self.color);
        let mut full_indication_len = full_indication_text.width();
        let mut short_indication = foreground_color(short_indication_text, self.color);
        let mut short_indication_len = short_indication_text.width();
        for display_slot in &self.other_focused_client_slots {
            let mut text = self.client_cursor(*display_slot);
            full_indication_len += 2;
            full_indication.push(EMPTY_TERMINAL_CHARACTER);
            full_indication.append(&mut text.clone());
            short_indication_len += 2;
            short_indication.push(EMPTY_TERMINAL_CHARACTER);
            short_indication.append(&mut text);
        }
        if full_indication_len + 4 <= max_length {
            // 2 for separators, 2 for padding
            let mut ret = vec![];
            ret.append(&mut left_separator);
            ret.push(EMPTY_TERMINAL_CHARACTER);
            ret.append(&mut full_indication);
            ret.push(EMPTY_TERMINAL_CHARACTER);
            ret.append(&mut right_separator);
            Some((ret, full_indication_len + 4))
        } else if short_indication_len + 4 <= max_length {
            // 2 for separators, 2 for padding
            let mut ret = vec![];
            ret.append(&mut left_separator);
            ret.push(EMPTY_TERMINAL_CHARACTER);
            ret.append(&mut short_indication);
            ret.push(EMPTY_TERMINAL_CHARACTER);
            ret.append(&mut right_separator);
            Some((ret, short_indication_len + 4))
        } else {
            None
        }
    }
    fn render_other_focused_users(
        &self,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        let mut left_separator = foreground_color(self.title_separator_left(), self.color);
        let mut right_separator = foreground_color(self.title_separator_right(), self.color);
        let full_indication_text = if self.other_focused_clients.len() == 1 {
            "FOCUSED USER:"
        } else {
            "FOCUSED USERS:"
        };
        let middle_indication_text = "U:";
        let mut full_indication = foreground_color(full_indication_text, self.color);
        let mut full_indication_len = full_indication_text.width();
        let mut middle_indication = foreground_color(middle_indication_text, self.color);
        let mut middle_indication_len = middle_indication_text.width();
        let mut short_indication = vec![];
        let mut short_indication_len = 0;
        for display_slot in &self.other_focused_client_slots {
            let mut text = self.client_cursor(*display_slot);
            full_indication_len += 2;
            full_indication.push(EMPTY_TERMINAL_CHARACTER);
            full_indication.append(&mut text.clone());
            middle_indication_len += 2;
            middle_indication.push(EMPTY_TERMINAL_CHARACTER);
            middle_indication.append(&mut text.clone());
            short_indication_len += 2;
            short_indication.push(EMPTY_TERMINAL_CHARACTER);
            short_indication.append(&mut text);
        }
        if full_indication_len + 4 <= max_length {
            // 2 for separators, 2 for padding
            let mut ret = vec![];
            ret.append(&mut left_separator);
            ret.push(EMPTY_TERMINAL_CHARACTER);
            ret.append(&mut full_indication);
            ret.push(EMPTY_TERMINAL_CHARACTER);
            ret.append(&mut right_separator);
            Some((ret, full_indication_len + 4))
        } else if middle_indication_len + 4 <= max_length {
            // 2 for separators, 2 for padding
            let mut ret = vec![];
            ret.append(&mut left_separator);
            ret.push(EMPTY_TERMINAL_CHARACTER);
            ret.append(&mut middle_indication);
            ret.push(EMPTY_TERMINAL_CHARACTER);
            ret.append(&mut right_separator);
            Some((ret, middle_indication_len + 4))
        } else if short_indication_len + 3 <= max_length {
            // 2 for separators, 1 for padding
            let mut ret = vec![];
            ret.append(&mut left_separator);
            ret.push(EMPTY_TERMINAL_CHARACTER);
            ret.append(&mut short_indication);
            ret.push(EMPTY_TERMINAL_CHARACTER);
            ret.append(&mut right_separator);
            Some((ret, short_indication_len + 3))
        } else {
            None
        }
    }
    fn render_title_middle(&self, max_length: usize) -> Option<(Vec<TerminalCharacter>, usize)> {
        // string and length because of color
        let renders_exit_status_in_title = self.pane_is_stacked_under
            || self.pane_is_stacked_over
            || !self.should_draw_pane_frames;
        if renders_exit_status_in_title && self.exit_status.is_some() {
            let (first_part, first_part_len) = self.first_exited_held_title_part_full();
            return if first_part_len <= max_length {
                Some((first_part, first_part_len))
            } else {
                None
            };
        }
        if self.is_main_client
            && self.other_focused_clients.is_empty()
            && !self.other_cursors_exist_in_session
        {
            None
        } else if self.is_main_client
            && self.other_focused_clients.is_empty()
            && self.other_cursors_exist_in_session
        {
            self.render_my_focus(max_length)
        } else if self.is_main_client && !self.other_focused_clients.is_empty() {
            self.render_my_and_others_focus(max_length)
        } else if !self.other_focused_clients.is_empty() {
            self.render_other_focused_users(max_length)
        } else {
            None
        }
    }
    fn render_title_left_side(&self, max_length: usize) -> Option<(Vec<TerminalCharacter>, usize)> {
        if let Some((query, status)) = &self.find_query {
            return (max_length > 2).then(|| self.find_title_part(query, *status, max_length - 2));
        }
        let Some(marker) = self.attention_marker.as_ref() else {
            return self.render_text_left_side(&self.title, max_length);
        };
        if max_length <= 6 || self.title.is_empty() {
            return self.render_text_left_side(&self.title, max_length);
        }
        let marker_text = format!("{} ", marker.text);
        let marker_width = marker_text.width();
        let (mut title_chars, title_width) =
            self.render_text_left_side(&self.title, max_length.saturating_sub(marker_width))?;
        let marker_chars = if marker.dim {
            dimmed_foreground_color(&marker_text, marker.color)
        } else {
            foreground_color(&marker_text, marker.color)
        };
        title_chars.extend(marker_chars);
        Some((title_chars, title_width + marker_width))
    }
    fn render_text_left_side(
        &self,
        title: &str,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        let middle_truncated_sign = "[..]";
        let middle_truncated_sign_long = "[...]";
        let full_text = format!(" {} ", title);
        if max_length <= 6 || title.is_empty() {
            None
        } else if graphemes::display_width(&full_text) <= max_length {
            Some((
                self.pane_title_characters(&full_text),
                graphemes::display_width(&full_text),
            ))
        } else {
            let length_of_each_half = (max_length - middle_truncated_sign.width()) / 2;
            let (first_part, first_part_width) =
                graphemes::prefix_within(&full_text, length_of_each_half);
            let (second_part, second_part_width) =
                graphemes::suffix_within(&full_text, length_of_each_half);

            let (title_left_side, title_length) = if first_part_width
                + middle_truncated_sign.width()
                + second_part_width
                < max_length
            {
                (
                    format!(
                        "{}{}{}",
                        first_part, middle_truncated_sign_long, second_part
                    ),
                    first_part_width + middle_truncated_sign_long.width() + second_part_width,
                )
            } else {
                (
                    format!("{}{}{}", first_part, middle_truncated_sign, second_part),
                    first_part_width + middle_truncated_sign.width() + second_part_width,
                )
            };
            Some((self.pane_title_characters(&title_left_side), title_length))
        }
    }
    fn three_part_title_line(
        &self,
        mut left_side: Vec<TerminalCharacter>,
        left_side_len: &usize,
        mut middle: Vec<TerminalCharacter>,
        middle_len: &usize,
        mut right_side: Vec<TerminalCharacter>,
        right_side_len: &usize,
    ) -> Vec<TerminalCharacter> {
        let total_title_length = self.geom.cols.saturating_sub(2); // 2 for the left and right corners
        let mut title_line = vec![];
        let left_side_start_position = self.geom.x + 1;
        let middle_start_position = self.geom.x + (total_title_length / 2) - (middle_len / 2) + 1;
        let right_side_start_position =
            (self.geom.x + self.geom.cols - 1).saturating_sub(*right_side_len);

        let mut col = self.geom.x;
        loop {
            if col == self.geom.x {
                title_line.append(&mut foreground_color(
                    self.get_corner(boundary_type::TOP_LEFT),
                    self.color,
                ));
            } else if col == self.geom.x + self.geom.cols - 1 {
                title_line.append(&mut foreground_color(
                    self.get_corner(boundary_type::TOP_RIGHT),
                    self.color,
                ));
            } else if col == left_side_start_position {
                title_line.append(&mut left_side);
                col += left_side_len;
                continue;
            } else if col == middle_start_position {
                title_line.append(&mut middle);
                col += middle_len;
                continue;
            } else if col == right_side_start_position {
                title_line.append(&mut right_side);
                col += right_side_len;
                continue;
            } else {
                title_line.append(&mut foreground_color(self.top_horizontal(), self.color));
            }
            if col == self.geom.x + self.geom.cols - 1 {
                break;
            }
            col += 1;
        }
        title_line
    }
    fn left_and_middle_title_line(
        &self,
        mut left_side: Vec<TerminalCharacter>,
        left_side_len: &usize,
        mut middle: Vec<TerminalCharacter>,
        middle_len: &usize,
    ) -> Vec<TerminalCharacter> {
        let total_title_length = self.geom.cols.saturating_sub(2); // 2 for the left and right corners
        let mut title_line = vec![];
        let left_side_start_position = self.geom.x + 1;
        let middle_start_position = self.geom.x + (total_title_length / 2) - (*middle_len / 2) + 1;

        let mut col = self.geom.x;
        loop {
            if col == self.geom.x {
                title_line.append(&mut foreground_color(
                    self.get_corner(boundary_type::TOP_LEFT),
                    self.color,
                ));
            } else if col == self.geom.x + self.geom.cols - 1 {
                title_line.append(&mut foreground_color(
                    self.get_corner(boundary_type::TOP_RIGHT),
                    self.color,
                ));
            } else if col == left_side_start_position {
                title_line.append(&mut left_side);
                col += *left_side_len;
                continue;
            } else if col == middle_start_position {
                title_line.append(&mut middle);
                col += *middle_len;
                continue;
            } else {
                title_line.append(&mut foreground_color(self.top_horizontal(), self.color));
            }
            if col == self.geom.x + self.geom.cols - 1 {
                break;
            }
            col += 1;
        }
        title_line
    }
    fn middle_only_title_line(
        &self,
        mut middle: Vec<TerminalCharacter>,
        middle_len: &usize,
    ) -> Vec<TerminalCharacter> {
        let total_title_length = self.geom.cols.saturating_sub(2); // 2 for the left and right corners
        let mut title_line = vec![];
        let middle_start_position = self.geom.x + (total_title_length / 2) - (*middle_len / 2) + 1;

        let mut col = self.geom.x;
        loop {
            if col == self.geom.x {
                title_line.append(&mut foreground_color(
                    self.get_corner(boundary_type::TOP_LEFT),
                    self.color,
                ));
            } else if col == self.geom.x + self.geom.cols - 1 {
                title_line.append(&mut foreground_color(
                    self.get_corner(boundary_type::TOP_RIGHT),
                    self.color,
                ));
            } else if col == middle_start_position {
                title_line.append(&mut middle);
                col += *middle_len;
                continue;
            } else {
                title_line.append(&mut foreground_color(self.top_horizontal(), self.color));
            }
            if col == self.geom.x + self.geom.cols - 1 {
                break;
            }
            col += 1;
        }
        title_line
    }
    fn two_part_title_line(
        &self,
        mut left_side: Vec<TerminalCharacter>,
        left_side_len: &usize,
        mut right_side: Vec<TerminalCharacter>,
        right_side_len: &usize,
    ) -> Vec<TerminalCharacter> {
        let mut left_boundary =
            foreground_color(self.get_corner(boundary_type::TOP_LEFT), self.color);
        let mut right_boundary =
            foreground_color(self.get_corner(boundary_type::TOP_RIGHT), self.color);
        let total_title_length = self.geom.cols.saturating_sub(2); // 2 for the left and right corners
        let mut middle = String::new();
        for _ in (left_side_len + right_side_len)..total_title_length {
            middle.push_str(self.top_horizontal());
        }
        let mut ret = vec![];
        ret.append(&mut left_boundary);
        ret.append(&mut left_side);
        ret.append(&mut foreground_color(&middle, self.color));
        ret.append(&mut right_side);
        ret.append(&mut right_boundary);
        ret
    }
    fn left_only_title_line(
        &self,
        mut left_side: Vec<TerminalCharacter>,
        left_side_len: &usize,
    ) -> Vec<TerminalCharacter> {
        let mut left_boundary =
            foreground_color(self.get_corner(boundary_type::TOP_LEFT), self.color);
        let mut right_boundary =
            foreground_color(self.get_corner(boundary_type::TOP_RIGHT), self.color);
        let total_title_length = self.geom.cols.saturating_sub(2); // 2 for the left and right corners
        let mut middle_padding = String::new();
        for _ in *left_side_len..total_title_length {
            middle_padding.push_str(self.top_horizontal());
        }
        let mut ret = vec![];
        ret.append(&mut left_boundary);
        ret.append(&mut left_side);
        ret.append(&mut foreground_color(&middle_padding, self.color));
        ret.append(&mut right_boundary);
        ret
    }
    fn empty_title_line(&self) -> Vec<TerminalCharacter> {
        let mut left_boundary =
            foreground_color(self.get_corner(boundary_type::TOP_LEFT), self.color);
        let mut right_boundary =
            foreground_color(self.get_corner(boundary_type::TOP_RIGHT), self.color);
        let total_title_length = self.geom.cols.saturating_sub(2); // 2 for the left and right corners
        let mut middle_padding = String::new();
        for _ in 0..total_title_length {
            middle_padding.push_str(self.top_horizontal());
        }
        let mut ret = vec![];
        ret.append(&mut left_boundary);
        ret.append(&mut foreground_color(&middle_padding, self.color));
        ret.append(&mut right_boundary);
        ret
    }
    fn title_line_with_middle(
        &self,
        middle: Vec<TerminalCharacter>,
        middle_len: &usize,
    ) -> Vec<TerminalCharacter> {
        let total_title_length = self.geom.cols.saturating_sub(2); // 2 for the left and right corners
        let length_of_each_side = total_title_length.saturating_sub(*middle_len + 2) / 2;
        let left_side = self.render_title_left_side(length_of_each_side);
        let right_side = self.render_title_right_side(length_of_each_side);

        match (left_side, right_side) {
            (Some((left_side, left_side_len)), Some((right_side, right_side_len))) => self
                .three_part_title_line(
                    left_side,
                    &left_side_len,
                    middle,
                    middle_len,
                    right_side,
                    &right_side_len,
                ),
            (Some((left_side, left_side_len)), None) => {
                self.left_and_middle_title_line(left_side, &left_side_len, middle, middle_len)
            },
            _ => self.middle_only_title_line(middle, middle_len),
        }
    }
    fn title_line_without_middle(&self) -> Vec<TerminalCharacter> {
        let total_title_length = self.geom.cols.saturating_sub(2); // 2 for the left and right corners
        let left_side = self.render_title_left_side(total_title_length);
        let right_side = left_side.as_ref().and_then(|(_left_side, left_side_len)| {
            let space_left = total_title_length.saturating_sub(*left_side_len + 1); // 1 for a middle separator
            self.render_title_right_side(space_left)
        });
        match (left_side, right_side) {
            (Some((left_side, left_side_len)), Some((right_side, right_side_len))) => {
                self.two_part_title_line(left_side, &left_side_len, right_side, &right_side_len)
            },
            (Some((left_side, left_side_len)), None) => {
                self.left_only_title_line(left_side, &left_side_len)
            },
            _ => self.empty_title_line(),
        }
    }
    fn render_title(&self) -> Result<Vec<TerminalCharacter>> {
        let total_title_length = self.geom.cols.saturating_sub(2); // 2 for the left and right corners

        let title_line = self
            .render_title_middle(total_title_length)
            .map(|(middle, middle_length)| self.title_line_with_middle(middle, &middle_length))
            .or_else(|| Some(self.title_line_without_middle()))
            .with_context(|| format!("failed to render title '{}'", self.title))?;
        Ok(self.highlight_title_line(title_line))
    }
    fn render_stack_list_row_entry(&self, entry: &StackListEntry) -> Vec<TerminalCharacter> {
        let usable_cols = self.geom.cols;
        let padding = if usable_cols >= StackListEntry::ROW_OVERHEAD + 1 {
            StackListEntry::ROW_PADDING
        } else {
            0
        };
        let label_cols = usable_cols - 2 * padding;
        let content = graphemes::truncate_end(&entry.label, label_cols, "…").into_owned();
        let unfocused_color = self.style.colors.frame_unselected.map(|frame| frame.base);
        let (color, bold) = if entry.is_selected || entry.is_emphasized {
            (self.color, true)
        } else {
            (unfocused_color, entry.stack_is_focused)
        };
        let mut label = styled_characters(&content, |styles| {
            if bold {
                styles.bold = Some(AnsiCode::On);
            } else {
                styles.dim = Some(AnsiCode::On);
            }
            if entry.is_selected {
                styles.underline = Some(AnsiCode::Underline(None));
            }
            if let Some(palette_color) = color {
                styles.foreground = Some(AnsiCode::from(palette_color));
            }
        });
        let mut line = Vec::with_capacity(usable_cols);
        line.extend(std::iter::repeat(EMPTY_TERMINAL_CHARACTER).take(padding));
        line.append(&mut label);
        let filled = padding + graphemes::display_width(&content);
        line.extend(
            std::iter::repeat(EMPTY_TERMINAL_CHARACTER).take(usable_cols.saturating_sub(filled)),
        );
        line
    }
    fn render_stack_list_entry(&self, entry: &StackListEntry) -> Vec<TerminalCharacter> {
        if entry.is_in_row {
            return self.render_stack_list_row_entry(entry);
        }
        let usable_cols = self.geom.cols;
        if usable_cols < StackListEntry::OVERHEAD {
            let marker = if entry.is_selected && usable_cols > 0 {
                ">"
            } else {
                ""
            };
            let label = graphemes::truncate_end(&entry.label, usable_cols - marker.len(), "…");
            let text = format!("{}{}", marker, label);
            let mut line = foreground_color(&text, self.color);
            line.extend(
                std::iter::repeat(EMPTY_TERMINAL_CHARACTER)
                    .take(usable_cols - graphemes::display_width(&text)),
            );
            return line;
        }
        let selection_marker = StackListEntry::SELECTION_MARKER;
        let marker_width = selection_marker.width();
        let corner_padding = StackListEntry::CORNER_PADDING;
        let corner_overhead = StackListEntry::OVERHEAD - marker_width;
        let inner_width = entry
            .width
            .min(usable_cols.saturating_sub(marker_width + corner_overhead));
        let content = graphemes::truncate_end(&entry.label, inner_width, "…").into_owned();
        let full_width_entry_length = marker_width + corner_overhead + inner_width;
        let entry_start = usable_cols.saturating_sub(full_width_entry_length) / 2;
        let left_budget = entry_start;
        let (mut focus_part, focus_length) = self
            .bracketed_focus_indicator(left_budget)
            .unwrap_or((vec![], 0));
        let mut line = Vec::with_capacity(usable_cols);
        line.append(&mut focus_part);
        for _ in focus_length..left_budget {
            line.push(EMPTY_TERMINAL_CHARACTER);
        }
        let unfocused_color = self.style.colors.frame_unselected.map(|frame| frame.base);
        let style_entry_text = |text: &str| {
            if entry.is_selected || entry.is_emphasized {
                foreground_color(text, self.color)
            } else if entry.stack_is_focused {
                foreground_color(text, unfocused_color)
            } else {
                dimmed_foreground_color(text, unfocused_color)
            }
        };
        if entry.is_selected {
            line.append(&mut foreground_color(selection_marker, None));
        } else {
            for _ in 0..marker_width {
                line.push(EMPTY_TERMINAL_CHARACTER);
            }
        }
        line.append(&mut foreground_color(self.left_vertical(), None));
        for _ in 0..corner_padding {
            line.push(EMPTY_TERMINAL_CHARACTER);
        }
        line.append(&mut style_entry_text(&content));
        let content_padding = inner_width.saturating_sub(graphemes::display_width(&content));
        for _ in 0..content_padding {
            line.push(EMPTY_TERMINAL_CHARACTER);
        }
        for _ in 0..corner_padding {
            line.push(EMPTY_TERMINAL_CHARACTER);
        }
        line.append(&mut foreground_color(self.right_vertical(), None));
        let mut occupied_columns = entry_start + full_width_entry_length;
        let (mut scroll_part, scroll_length) = self
            .bracketed_scroll_indicator(usable_cols.saturating_sub(occupied_columns))
            .unwrap_or((vec![], 0));
        if self.exit_status.is_some() {
            let (mut exit_part, exit_length) = self.first_exited_held_title_part_full();
            if occupied_columns + 1 + exit_length + scroll_length <= usable_cols {
                line.push(EMPTY_TERMINAL_CHARACTER);
                line.append(&mut exit_part);
                occupied_columns += 1 + exit_length;
            }
        }
        while occupied_columns < usable_cols.saturating_sub(scroll_length) {
            line.push(EMPTY_TERMINAL_CHARACTER);
            occupied_columns += 1;
        }
        line.append(&mut scroll_part);
        if self.has_attention {
            for character in &mut line {
                character.styles.update(apply_attention_colors);
            }
        }
        line
    }
    fn render_one_line_title(&self) -> Result<Vec<TerminalCharacter>> {
        if self.should_draw_pane_frames {
            let total_title_length = self.geom.cols.saturating_sub(2);
            let title_line = self
                .render_title_middle(total_title_length)
                .map(|(middle, middle_length)| self.title_line_with_middle(middle, &middle_length))
                .or_else(|| Some(self.title_line_without_middle()))
                .with_context(|| format!("failed to render title '{}'", self.title))?;
            return Ok(self.highlight_title_line(title_line));
        }

        if self.acme_title {
            return Ok(self.highlight_title_line(self.render_acme_title_line()));
        }

        if self.frameless_title_fills_width {
            return Ok(self.highlight_title_line(self.title_line_without_middle()));
        }

        let width = self.geom.cols;
        let title = self.bracketed_pane_title(width);
        let title_length = title.as_ref().map(|(_, length)| *length).unwrap_or(0);
        let side_budget = width.saturating_sub(title_length) / 2;
        let focus = self.bracketed_focus_indicator(side_budget);
        let focus_length = focus.as_ref().map(|(_, length)| *length).unwrap_or(0);
        let right_budget = width.saturating_sub(focus_length + title_length);
        let right = self.bracketed_scroll_indicator(right_budget);
        Ok(self.highlight_title_line(self.compose_bracketed_title(focus, title, right)))
    }
    fn render_acme_title_line(&self) -> Vec<TerminalCharacter> {
        render_acme_title_line_for_pane(
            &self.title,
            self.geom.cols,
            self.is_main_client,
            self.effective_title_mode(),
            self.find_query
                .as_ref()
                .map(|(query, feedback)| (query.as_str(), *feedback)),
            self.title_status,
            self.title_status_trailing_spaces(),
        )
    }
    fn title_status_trailing_spaces(&self) -> usize {
        // Frameless titles with a right content offset lose their last cell to
        // the vertical boundary renderer, so reserve one extra status pad cell.
        1 + usize::from(self.content_offset.right != 0 && !self.should_draw_pane_frames)
    }
    fn bracketed_title_part(&self, content: &str) -> (Vec<TerminalCharacter>, usize) {
        let text = format!(" [ {} ] ", content);
        (
            foreground_color(&text, self.color),
            graphemes::display_width(&text),
        )
    }
    fn bracketed_title_part_from_characters(
        &self,
        mut content: Vec<TerminalCharacter>,
        content_length: usize,
    ) -> (Vec<TerminalCharacter>, usize) {
        let mut part = foreground_color(" [ ", self.color);
        part.append(&mut content);
        part.append(&mut foreground_color(" ] ", self.color));
        (part, content_length + 6)
    }
    fn plain_title_part(&self, content: &str) -> (Vec<TerminalCharacter>, usize) {
        let text = format!(" {} ", content);
        (
            self.pane_title_characters(&text),
            graphemes::display_width(&text),
        )
    }
    /// Draw the Find prompt with the same single-cell padding as a plain frame title.
    fn find_title_part(
        &self,
        query: &str,
        status: Option<SearchStatus>,
        available: usize,
    ) -> (Vec<TerminalCharacter>, usize) {
        let mut part = self.pane_title_characters(" ");
        let query_style = part[0].styles.clone();
        let width = append_find_prompt(&mut part, query, status, &query_style, available);
        part.extend(self.pane_title_characters(" "));
        (part, width + 2)
    }
    fn bracketed_pane_title(&self, max_length: usize) -> Option<(Vec<TerminalCharacter>, usize)> {
        let title_padding = 2;
        if (self.title.is_empty() && self.find_query.is_none()) || max_length <= title_padding {
            return None;
        }
        let exit_part = self
            .exit_status
            .is_some()
            .then(|| self.first_exited_held_title_part_full());
        let exit_length = exit_part.as_ref().map(|(_, length)| *length).unwrap_or(0);
        let content_max_length = max_length.saturating_sub(title_padding + exit_length);
        let marker_part = self.attention_marker.as_ref().and_then(|marker| {
            if content_max_length < graphemes::display_width(&marker.text) + 4 {
                return None;
            }
            let text = marker.text.clone();
            let mut characters = if marker.dim {
                dimmed_foreground_color(&text, marker.color)
            } else {
                foreground_color(&text, marker.color)
            };
            characters.append(&mut foreground_color(" ", self.color));
            let width = graphemes::display_width(&text) + 1;
            Some((characters, width))
        });
        let marker_length = marker_part.as_ref().map(|(_, length)| *length).unwrap_or(0);
        let content_max_length = content_max_length.saturating_sub(marker_length);
        let (mut part, mut length) = match &self.find_query {
            Some((query, status)) => self.find_title_part(query, *status, content_max_length),
            None => self.plain_title_part(&graphemes::truncate_end(
                &self.title,
                content_max_length,
                "…",
            )),
        };
        if let Some((mut marker, marker_length)) = marker_part {
            part.append(&mut marker);
            length += marker_length;
        }
        if let Some((mut exit, exit_length)) = exit_part {
            part.append(&mut exit);
            length += exit_length;
        }
        Some((part, length))
    }
    fn bracketed_scroll_indicator(
        &self,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        let has_scroll = self.scroll_position.0 > 0 || self.scroll_position.1 > 0;
        if !(has_scroll && self.is_selectable) {
            return None;
        }
        let full_indication = format!(
            "SCROLL: {}/{}",
            self.scroll_position.0, self.scroll_position.1
        );
        let (full_part, full_length) = self.bracketed_title_part(&full_indication);
        if full_length <= max_length {
            return Some((full_part, full_length));
        }
        let short_indication = format!("{}/{}", self.scroll_position.0, self.scroll_position.1);
        let (short_part, short_length) = self.bracketed_title_part(&short_indication);
        if short_length <= max_length {
            return Some((short_part, short_length));
        }
        None
    }
    fn bracketed_focus_indicator(
        &self,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        if self.is_main_client
            && self.other_focused_clients.is_empty()
            && !self.other_cursors_exist_in_session
        {
            None
        } else if self.is_main_client
            && self.other_focused_clients.is_empty()
            && self.other_cursors_exist_in_session
        {
            let (full_part, full_length) = self.bracketed_title_part("MY FOCUS");
            if full_length <= max_length {
                Some((full_part, full_length))
            } else {
                let (short_part, short_length) = self.bracketed_title_part("ME");
                (short_length <= max_length).then_some((short_part, short_length))
            }
        } else if self.is_main_client && !self.other_focused_clients.is_empty() {
            self.bracketed_focused_users("MY FOCUS AND:", "+", max_length)
        } else if !self.other_focused_clients.is_empty() {
            let full_label = if self.other_focused_clients.len() == 1 {
                "FOCUSED USER:"
            } else {
                "FOCUSED USERS:"
            };
            self.bracketed_focused_users(full_label, "U:", max_length)
        } else {
            None
        }
    }
    fn focused_users_part(&self, label: &str) -> (Vec<TerminalCharacter>, usize) {
        let mut content = foreground_color(label, self.color);
        let mut content_length = label.width();
        for display_slot in &self.other_focused_client_slots {
            content.push(EMPTY_TERMINAL_CHARACTER);
            content.append(&mut self.client_cursor(*display_slot));
            content_length += 2;
        }
        self.bracketed_title_part_from_characters(content, content_length)
    }
    fn focused_users_cursors_part(&self) -> (Vec<TerminalCharacter>, usize) {
        let mut content = vec![];
        let mut content_length = 0;
        for display_slot in &self.other_focused_client_slots {
            if content_length > 0 {
                content.push(EMPTY_TERMINAL_CHARACTER);
                content_length += 1;
            }
            content.append(&mut self.client_cursor(*display_slot));
            content_length += 1;
        }
        self.bracketed_title_part_from_characters(content, content_length)
    }
    fn bracketed_focused_users(
        &self,
        full_label: &str,
        short_label: &str,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        let (full_part, full_length) = self.focused_users_part(full_label);
        if full_length <= max_length {
            return Some((full_part, full_length));
        }
        let (short_part, short_length) = self.focused_users_part(short_label);
        if short_length <= max_length {
            return Some((short_part, short_length));
        }
        let (cursors_part, cursors_length) = self.focused_users_cursors_part();
        (cursors_length <= max_length).then_some((cursors_part, cursors_length))
    }
    fn compose_bracketed_title(
        &self,
        left: Option<(Vec<TerminalCharacter>, usize)>,
        middle: Option<(Vec<TerminalCharacter>, usize)>,
        right: Option<(Vec<TerminalCharacter>, usize)>,
    ) -> Vec<TerminalCharacter> {
        let width = self.geom.cols;
        let left_length = left.as_ref().map(|(_, length)| *length).unwrap_or(0);
        let middle_length = middle.as_ref().map(|(_, length)| *length).unwrap_or(0);
        let right_length = right.as_ref().map(|(_, length)| *length).unwrap_or(0);
        let centered_start = (width / 2)
            .saturating_sub(middle_length / 2)
            .max(left_length);
        let middle_start = if middle.is_some() {
            if right_length > 0 {
                let scroll_start = width.saturating_sub(right_length);
                let centered_end = centered_start + middle_length;
                if centered_end > scroll_start {
                    scroll_start.saturating_sub(middle_length).max(left_length)
                } else {
                    centered_start
                }
            } else {
                centered_start
            }
        } else {
            left_length
        };
        let middle_end = if middle.is_some() {
            middle_start + middle_length
        } else {
            left_length
        };
        let right_start = width.saturating_sub(right_length).max(middle_end);
        let fill_character = if self.pane_is_stacked {
            foreground_color(self.bottom_horizontal(), self.color)
                .into_iter()
                .next()
                .unwrap_or(EMPTY_TERMINAL_CHARACTER)
        } else {
            EMPTY_TERMINAL_CHARACTER
        };
        let mut placements: Vec<(usize, Vec<TerminalCharacter>, usize)> = vec![];
        if let Some((characters, length)) = left {
            placements.push((0, characters, length));
        }
        if let Some((characters, length)) = middle {
            placements.push((middle_start, characters, length));
        }
        if let Some((characters, length)) = right {
            placements.push((right_start, characters, length));
        }
        let mut title_line = vec![];
        let mut col = 0;
        while col < width {
            if let Some(index) = placements.iter().position(|(start, _, _)| *start == col) {
                let (_, mut characters, length) = placements.remove(index);
                title_line.append(&mut characters);
                col += length;
            } else {
                title_line.push(fill_character.clone());
                col += 1;
            }
        }
        title_line
    }
    fn render_highlight_tooltip_undertitle(&self) -> Result<Vec<TerminalCharacter>> {
        let max_undertitle_length = self.geom.cols.saturating_sub(2);

        let mut left_boundary =
            foreground_color(self.get_corner(boundary_type::BOTTOM_LEFT), self.color);
        let mut right_boundary =
            foreground_color(self.get_corner(boundary_type::BOTTOM_RIGHT), self.color);

        let tooltip_text = self.highlight_tooltip.as_deref().unwrap_or("");
        let text = format!(" Alt <Click> - {} ", tooltip_text);
        let text_len = graphemes::display_width(&text);
        if text_len > max_undertitle_length {
            return Ok(self.empty_undertitle(max_undertitle_length));
        }

        let mut text_characters = foreground_color(&text, self.color);

        let padding_len = max_undertitle_length.saturating_sub(text_len);
        let mut padding = String::new();
        for _ in 0..padding_len {
            padding.push_str(self.bottom_horizontal());
        }

        let mut ret = vec![];
        ret.append(&mut left_boundary);
        ret.append(&mut text_characters);
        ret.append(&mut foreground_color(&padding, self.color));
        ret.append(&mut right_boundary);
        Ok(ret)
    }
    fn render_help_text_undertitle(&self) -> Result<Vec<TerminalCharacter>> {
        let max_undertitle_length = self.geom.cols.saturating_sub(2);

        let mut left_boundary =
            foreground_color(self.get_corner(boundary_type::BOTTOM_LEFT), self.color);
        let mut right_boundary =
            foreground_color(self.get_corner(boundary_type::BOTTOM_RIGHT), self.color);

        // Try different versions of the help text from longest to shortest
        let (mut help_text_characters, help_text_len) = if let Some((chars, len)) =
            self.help_text_version_full(max_undertitle_length)
        {
            (chars, len)
        } else if let Some((chars, len)) = self.help_text_version_medium(max_undertitle_length) {
            (chars, len)
        } else if let Some((chars, len)) = self.help_text_version_short(max_undertitle_length) {
            (chars, len)
        } else {
            return Ok(self.empty_undertitle(max_undertitle_length));
        };

        let padding_len = max_undertitle_length.saturating_sub(help_text_len);
        let mut padding = String::new();
        for _ in 0..padding_len {
            padding.push_str(self.bottom_horizontal());
        }

        let mut ret = vec![];
        ret.append(&mut left_boundary);
        ret.append(&mut help_text_characters);
        ret.append(&mut foreground_color(&padding, self.color));
        ret.append(&mut right_boundary);
        Ok(ret)
    }

    fn help_text_version_full(&self, max_length: usize) -> Option<(Vec<TerminalCharacter>, usize)> {
        self.help_text_version(max_length, HintTier::Full)
    }

    fn help_text_version_medium(
        &self,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        self.help_text_version(max_length, HintTier::Medium)
    }

    fn help_text_version_short(
        &self,
        max_length: usize,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        self.help_text_version(max_length, HintTier::Minimal)
    }

    fn help_text_version(
        &self,
        max_length: usize,
        tier: HintTier,
    ) -> Option<(Vec<TerminalCharacter>, usize)> {
        let segments = resize_segments(self.is_floating, self.mouse_scroll_resize, tier);
        let (characters, length) = self.render_hint_segments(&segments);
        (length <= max_length).then_some((characters, length))
    }

    fn render_held_undertitle(&self) -> Result<Vec<TerminalCharacter>> {
        let max_undertitle_length = self.geom.cols.saturating_sub(2); // 2 for the left and right corners
        let (mut first_part, first_part_len) = self.first_exited_held_title_part_full();
        let mut left_boundary =
            foreground_color(self.get_corner(boundary_type::BOTTOM_LEFT), self.color);
        let mut right_boundary =
            foreground_color(self.get_corner(boundary_type::BOTTOM_RIGHT), self.color);
        let res = if self.is_main_client {
            let (mut second_part, second_part_len) = self.second_held_title_part_full();
            let full_text_len = first_part_len + second_part_len;
            if full_text_len <= max_undertitle_length {
                // render exit status and tips
                let mut padding = String::new();
                for _ in full_text_len..max_undertitle_length {
                    padding.push_str(self.bottom_horizontal());
                }
                let mut ret = vec![];
                ret.append(&mut left_boundary);
                ret.append(&mut first_part);
                ret.append(&mut second_part);
                ret.append(&mut foreground_color(&padding, self.color));
                ret.append(&mut right_boundary);
                ret
            } else if first_part_len <= max_undertitle_length {
                // render only exit status
                let mut padding = String::new();
                for _ in first_part_len..max_undertitle_length {
                    padding.push_str(self.bottom_horizontal());
                }
                let mut ret = vec![];
                ret.append(&mut left_boundary);
                ret.append(&mut first_part);
                ret.append(&mut foreground_color(&padding, self.color));
                ret.append(&mut right_boundary);
                ret
            } else {
                self.empty_undertitle(max_undertitle_length)
            }
        } else {
            if first_part_len <= max_undertitle_length {
                // render first part
                let full_text_len = first_part_len;
                let mut padding = String::new();
                for _ in full_text_len..max_undertitle_length {
                    padding.push_str(self.bottom_horizontal());
                }
                let mut ret = vec![];
                ret.append(&mut left_boundary);
                ret.append(&mut first_part);
                ret.append(&mut foreground_color(&padding, self.color));
                ret.append(&mut right_boundary);
                ret
            } else {
                self.empty_undertitle(max_undertitle_length)
            }
        };
        Ok(res)
    }
    fn render_mouse_shortcuts_undertitle(&self) -> Result<Vec<TerminalCharacter>> {
        let max_undertitle_length = self.geom.cols.saturating_sub(2); // 2 for the left and right corners
        let mut left_boundary =
            foreground_color(self.get_corner(boundary_type::BOTTOM_LEFT), self.color);
        let mut right_boundary =
            foreground_color(self.get_corner(boundary_type::BOTTOM_RIGHT), self.color);
        let res = if self.is_main_client {
            self.empty_undertitle(max_undertitle_length)
        } else {
            let (mut hover_shortcuts, hover_shortcuts_len) = self.hover_shortcuts_part_full();
            if hover_shortcuts_len <= max_undertitle_length {
                // render exit status and tips
                let mut padding = String::new();
                for _ in hover_shortcuts_len..max_undertitle_length {
                    padding.push_str(self.bottom_horizontal());
                }
                let mut ret = vec![];
                ret.append(&mut left_boundary);
                ret.append(&mut hover_shortcuts);
                ret.append(&mut foreground_color(&padding, self.color));
                ret.append(&mut right_boundary);
                ret
            } else {
                self.empty_undertitle(max_undertitle_length)
            }
        };
        Ok(res)
    }
    pub fn clicked_on_pinned(&self, position: Position) -> bool {
        if self.is_floating {
            // TODO: this is not entirely accurate because our relative position calculation in
            // itself isn't - when that is fixed, we should adjust this as well
            let checkbox_center_position = self.geom.cols.saturating_sub(5);
            let checkbox_position_start = checkbox_center_position.saturating_sub(1);
            let checkbox_position_end = checkbox_center_position + 1;
            if position.line() == -1
                && (position.column() >= checkbox_position_start
                    && position.column() <= checkbox_position_end)
            {
                return true;
            }
        }
        false
    }
    pub fn render(&self) -> Result<(Vec<CharacterChunk>, Option<String>)> {
        let err_context = || "failed to render pane frame";
        let mut character_chunks = vec![];
        if self.omit_title {
            return Ok((character_chunks, None));
        }
        if let Some(entry) = &self.stack_list_entry {
            character_chunks.push(CharacterChunk::new(
                self.render_stack_list_entry(entry),
                self.geom.x,
                self.geom.y,
            ));
            return Ok((character_chunks, None));
        }
        if self.geom.rows == 1 || !self.should_draw_pane_frames {
            // we do this explicitly when not drawing pane frames because this should only happen
            // if this is a stacked pane with pane frames off (and it doesn't necessarily have only
            // 1 row because it could also be a flexible stacked pane)
            // in this case we should always draw the pane title line, and only the title line
            let mut one_line_title = self.render_one_line_title().with_context(err_context)?;

            if self.content_offset.right != 0 && !self.should_draw_pane_frames {
                // here what happens is that the title should be offset to the right
                // in order to give room to the boundaries between the panes to be drawn
                one_line_title.pop();
            }
            let y_coords_of_title =
                if self.frameless_title_on_previous_line && !self.should_draw_pane_frames {
                    self.geom.y.saturating_sub(1)
                } else if self.pane_is_stacked_under && !self.should_draw_pane_frames {
                    // we only want to use the bottom offset in this case because panes that are
                    // stacked above the flexible pane should actually appear exactly where they are on
                    // screen, the content offset being "absorbed" by the flexible pane below them
                    self.geom.y.saturating_sub(self.content_offset.bottom)
                } else {
                    self.geom.y
                };

            character_chunks.push(CharacterChunk::new(
                one_line_title,
                self.geom.x,
                y_coords_of_title,
            ));
        } else {
            for row in 0..self.geom.rows {
                if row == 0 {
                    // top row
                    let title = self.render_title().with_context(err_context)?;
                    let x = self.geom.x;
                    let y = self.geom.y + row;
                    character_chunks.push(CharacterChunk::new(title, x, y));
                } else if row == self.geom.rows - 1 {
                    // bottom row
                    if self.highlight_tooltip.is_some() && self.is_main_client {
                        let x = self.geom.x;
                        let y = self.geom.y + row;
                        character_chunks.push(CharacterChunk::new(
                            self.render_highlight_tooltip_undertitle()
                                .with_context(err_context)?,
                            x,
                            y,
                        ));
                    } else if self.show_help_text && self.is_main_client && self.mouse_hover_tips {
                        let x = self.geom.x;
                        let y = self.geom.y + row;
                        character_chunks.push(CharacterChunk::new(
                            self.render_help_text_undertitle()
                                .with_context(err_context)?,
                            x,
                            y,
                        ));
                    } else if self.mouse_is_hovering_over_pane
                        && !self.is_main_client
                        && self.mouse_hover_tips
                    {
                        let x = self.geom.x;
                        let y = self.geom.y + row;
                        character_chunks.push(CharacterChunk::new(
                            self.render_mouse_shortcuts_undertitle()
                                .with_context(err_context)?,
                            x,
                            y,
                        ));
                    } else if self.exit_status.is_some() || self.is_first_run {
                        let x = self.geom.x;
                        let y = self.geom.y + row;
                        character_chunks.push(CharacterChunk::new(
                            self.render_held_undertitle().with_context(err_context)?,
                            x,
                            y,
                        ));
                    } else {
                        let mut bottom_row = vec![];
                        for col in 0..self.geom.cols {
                            let boundary = if col == 0 {
                                // bottom left corner
                                self.get_corner(boundary_type::BOTTOM_LEFT)
                            } else if col == self.geom.cols - 1 {
                                // bottom right corner
                                self.get_corner(boundary_type::BOTTOM_RIGHT)
                            } else {
                                self.bottom_horizontal()
                            };

                            let mut boundary_character = foreground_color(boundary, self.color);
                            bottom_row.append(&mut boundary_character);
                        }
                        let x = self.geom.x;
                        let y = self.geom.y + row;
                        character_chunks.push(CharacterChunk::new(bottom_row, x, y));
                    }
                } else {
                    let boundary_character_left =
                        foreground_color(self.left_vertical(), self.color);
                    let boundary_character_right =
                        foreground_color(self.right_vertical(), self.color);

                    let x = self.geom.x;
                    let y = self.geom.y + row;
                    character_chunks.push(CharacterChunk::new(boundary_character_left, x, y));

                    let x = (self.geom.x + self.geom.cols).saturating_sub(1);
                    let y = self.geom.y + row;
                    character_chunks.push(CharacterChunk::new(boundary_character_right, x, y));
                }
            }
        }
        Ok((character_chunks, None))
    }
    fn render_hint_segments(&self, segments: &[HintSegment]) -> (Vec<TerminalCharacter>, usize) {
        let mut characters = vec![];
        let mut length = 0;
        for segment in segments {
            let color = match segment.level {
                HintLevel::Plain => self.color,
                HintLevel::Emphasis => Some(self.style.colors.text_unselected.emphasis_0),
                HintLevel::Emphasis2 => Some(self.style.colors.text_unselected.emphasis_2),
                HintLevel::Error => Some(self.style.colors.exit_code_error.base),
                HintLevel::Success => Some(self.style.colors.exit_code_success.base),
            };
            characters.append(&mut foreground_color(&segment.text, color));
            length += segment.text.width();
        }
        (characters, length)
    }
    fn first_exited_held_title_part_full(&self) -> (Vec<TerminalCharacter>, usize) {
        match self.exit_status {
            Some(ExitStatus::Code(exit_code)) => {
                self.render_hint_segments(&exit_code_segments(HintExitStatus::Code(exit_code)))
            },
            Some(ExitStatus::Exited) => {
                self.render_hint_segments(&exit_code_segments(HintExitStatus::Exited))
            },
            None => (foreground_color(self.bottom_horizontal(), self.color), 1),
        }
    }
    fn second_held_title_part_full(&self) -> (Vec<TerminalCharacter>, usize) {
        self.render_hint_segments(&rerun_segments(self.is_first_run, HintTier::Full))
    }
    fn hover_shortcuts_part_full(&self) -> (Vec<TerminalCharacter>, usize) {
        self.render_hint_segments(&hover_segments(HintTier::Full))
    }
    fn empty_undertitle(&self, max_undertitle_length: usize) -> Vec<TerminalCharacter> {
        let mut left_boundary =
            foreground_color(self.get_corner(boundary_type::BOTTOM_LEFT), self.color);
        let mut right_boundary =
            foreground_color(self.get_corner(boundary_type::BOTTOM_RIGHT), self.color);
        let mut ret = vec![];
        let mut padding = String::new();
        for _ in 0..max_undertitle_length {
            padding.push_str(self.bottom_horizontal());
        }
        ret.append(&mut left_boundary);
        ret.append(&mut foreground_color(&padding, self.color));
        ret.append(&mut right_boundary);
        ret
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zellij_utils::data::Style;
    use zellij_utils::pane_size::{Offset, Viewport};

    fn pane_frame_with(mouse_scroll_resize: bool, is_floating: bool, cols: usize) -> PaneFrame {
        PaneFrame::new(
            Viewport {
                x: 0,
                y: 0,
                cols,
                rows: 10,
            },
            (0, 0),
            String::new(),
            FrameParams {
                focused_client: None,
                is_main_client: true,
                other_focused_clients: vec![],
                other_focused_client_slots: vec![],
                style: Style::default(),
                border_style: BorderStyle::default(),
                color: None,
                other_cursors_exist_in_session: false,
                pane_is_stacked_over: false,
                pane_is_stacked_under: false,
                pane_is_stacked: false,
                should_draw_pane_frames: true,
                frameless_title_fills_width: false,
                frameless_title_on_previous_line: false,
                acme_title: false,
                title_mode: PaneTitleMode::Normal,
                title_status: PaneTitleStatus::default(),
                force_render: false,
                pane_is_floating: is_floating,
                content_offset: Offset::default(),
                mouse_is_hovering_over_pane: false,
                pane_is_selectable: true,
                show_help_text: true,
                highlight_tooltip: None,
                omit_title: false,
                frame_geom_override: None,
                stack_list_entry: None,
                blank_title: false,
                mouse_scroll_resize,
                mouse_hover_tips: true,
                dimmed: false,
                guest_choice_indicator: None,
            },
        )
    }

    fn characters_to_string(chars: &[TerminalCharacter]) -> String {
        let mut text = String::new();
        for c in chars {
            c.push_text_to(&mut text);
        }
        text
    }

    const CLUSTER_TITLE: &str =
        "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} caf\u{0065}\u{0301} \u{1F1E9}\u{1F1EA} \u{4F60}\u{597D} end";

    fn title_frame(title: &str, cols: usize, framed: bool) -> PaneFrame {
        let mut frame = pane_frame_with(false, false, cols);
        frame.title = title.to_string();
        frame.geom.rows = 3;
        frame.mouse_hover_tips = false;
        frame.show_help_text = false;
        frame.should_draw_pane_frames = framed;
        frame
    }

    fn first_row(frame: &PaneFrame) -> Vec<TerminalCharacter> {
        let (chunks, _) = frame.render().unwrap();
        let mut row: Vec<&CharacterChunk> = chunks.iter().filter(|c| c.y == 0).collect();
        row.sort_by_key(|c| c.x);
        row.iter()
            .flat_map(|c| c.terminal_characters.iter().cloned())
            .collect()
    }

    fn assert_cells_are_whole_clusters(cells: &[TerminalCharacter], title: &str) {
        let allowed: Vec<&str> = graphemes::clusters(title).map(|(c, _)| c).collect();
        for cell in cells {
            let text = cell.text().into_owned();
            if text.chars().count() > 1 {
                assert!(allowed.contains(&text.as_str()), "split cluster {:?}", text);
            }
            assert!(
                !text.starts_with('\u{200D}') && !text.starts_with('\u{0301}'),
                "cell starts with a zero-width code point: {:?}",
                text
            );
        }
    }

    #[test]
    fn titles_with_clusters_fill_exactly_the_frame_width() {
        for cols in 8..40 {
            let frame = title_frame(CLUSTER_TITLE, cols, true);
            let cells = first_row(&frame);
            let width: usize = cells.iter().map(|c| c.width()).sum();
            assert_eq!(
                width,
                cols,
                "cols={} row={:?}",
                cols,
                characters_to_string(&cells)
            );
            assert_cells_are_whole_clusters(&cells, CLUSTER_TITLE);
            let last = cells.last().unwrap().text().into_owned();
            assert!(last == "┐" || last == "╮", "cols={} last={:?}", cols, last);
        }
    }

    #[test]
    fn frameless_one_line_titles_with_clusters_fill_exactly_the_width() {
        for cols in 4..40 {
            let frame = title_frame(CLUSTER_TITLE, cols, false);
            let cells = first_row(&frame);
            let width: usize = cells.iter().map(|c| c.width()).sum();
            assert!(
                width <= cols,
                "cols={} row={:?}",
                cols,
                characters_to_string(&cells)
            );
            assert_cells_are_whole_clusters(&cells, CLUSTER_TITLE);
        }
    }

    #[test]
    fn stacked_list_entries_with_clusters_fill_exactly_the_width() {
        for cols in 10..40 {
            let mut frame = title_frame(CLUSTER_TITLE, cols, true);
            frame.stack_list_entry = Some(StackListEntry {
                width: graphemes::display_width(CLUSTER_TITLE),
                label: CLUSTER_TITLE.to_string(),
                is_selected: true,
                is_emphasized: false,
                stack_is_focused: true,
                is_in_row: false,
            });
            let cells = frame.render_stack_list_entry(frame.stack_list_entry.as_ref().unwrap());
            let width: usize = cells.iter().map(|c| c.width()).sum();
            assert_eq!(
                width,
                cols,
                "cols={} row={:?}",
                cols,
                characters_to_string(&cells)
            );
            assert_cells_are_whole_clusters(&cells, CLUSTER_TITLE);
        }
    }

    #[test]
    fn stack_list_entries_fit_the_allocated_width() {
        for label in ["", "foo", "terminal", "界", CLUSTER_TITLE] {
            let label_width = graphemes::display_width(label);
            let natural_width = label_width + StackListEntry::OVERHEAD;
            for selected in [false, true] {
                for cols in 0..=natural_width {
                    let frame = title_frame(label, cols, true);
                    let entry = StackListEntry {
                        width: label_width,
                        label: label.to_owned(),
                        is_selected: selected,
                        is_emphasized: false,
                        stack_is_focused: true,
                        is_in_row: false,
                    };
                    let cells = frame.render_stack_list_entry(&entry);
                    assert_eq!(cells.iter().map(|cell| cell.width()).sum::<usize>(), cols);
                    assert_cells_are_whole_clusters(&cells, label);
                    if cols == natural_width {
                        assert!(characters_to_string(&cells).contains(label));
                    }
                }
            }
        }
    }

    #[test]
    fn stack_list_row_entries_fit_the_allocated_width() {
        for label in ["", "foo", "terminal", "界", CLUSTER_TITLE] {
            let label_width = graphemes::display_width(label);
            let natural_width = label_width + StackListEntry::ROW_OVERHEAD;
            for selected in [false, true] {
                for cols in 0..=natural_width {
                    let frame = title_frame(label, cols, true);
                    let entry = StackListEntry {
                        width: label_width,
                        label: label.to_owned(),
                        is_selected: selected,
                        is_emphasized: false,
                        stack_is_focused: true,
                        is_in_row: true,
                    };
                    let cells = frame.render_stack_list_entry(&entry);
                    assert_eq!(cells.iter().map(|cell| cell.width()).sum::<usize>(), cols);
                    assert_cells_are_whole_clusters(&cells, label);
                    let text = characters_to_string(&cells);
                    assert!(!text.contains('>') && !text.contains('│'), "{:?}", text);
                    if cols == natural_width {
                        assert_eq!(text, format!(" {} ", label));
                    }
                }
            }
        }
    }

    #[test]
    fn only_the_selected_stack_list_row_entry_is_underlined() {
        for selected in [false, true] {
            let frame = title_frame("vim", 5, true);
            let entry = StackListEntry {
                width: 3,
                label: "vim".to_owned(),
                is_selected: selected,
                is_emphasized: false,
                stack_is_focused: true,
                is_in_row: true,
            };
            let cells = frame.render_stack_list_entry(&entry);
            let underlined: Vec<bool> = cells
                .iter()
                .map(|cell| cell.styles.underline == Some(AnsiCode::Underline(None)))
                .collect();
            assert_eq!(
                underlined,
                vec![false, selected, selected, selected, false],
                "selected={}",
                selected
            );
        }
    }

    #[test]
    fn floating_and_pinned_titles_with_clusters_fill_exactly_the_width() {
        for cols in 12..40 {
            let mut frame = title_frame(CLUSTER_TITLE, cols, true);
            frame.is_floating = true;
            frame.is_pinned = true;
            let cells = first_row(&frame);
            let width: usize = cells.iter().map(|c| c.width()).sum();
            assert_eq!(
                width,
                cols,
                "cols={} row={:?}",
                cols,
                characters_to_string(&cells)
            );
            assert_cells_are_whole_clusters(&cells, CLUSTER_TITLE);
        }
    }

    fn frame_rows(border_style: BorderStyle) -> Vec<String> {
        let mut frame = pane_frame_with(false, false, 10);
        frame.border_style = border_style;
        frame.geom.rows = 3;
        frame.mouse_hover_tips = false;
        frame.show_help_text = false;
        let (chunks, _) = frame.render().unwrap();
        let mut rows: Vec<(usize, usize, String)> = chunks
            .iter()
            .map(|c| (c.y, c.x, characters_to_string(&c.terminal_characters)))
            .collect();
        rows.sort();
        let mut by_row: Vec<String> = vec![String::new(); 3];
        for (y, _x, text) in rows {
            by_row[y].push_str(&text);
        }
        by_row
    }

    #[test]
    fn single_line_frame_with_rounded_corners() {
        let rows = frame_rows(BorderStyle {
            rounded_corners: true,
            ..Default::default()
        });
        assert!(rows[0].starts_with('╭'), "{}", rows[0]);
        assert!(rows[0].ends_with('╮'), "{}", rows[0]);
        assert_eq!(rows[1], "││");
        assert_eq!(rows[2], "╰────────╯");
    }

    #[test]
    fn double_top_border_with_single_sides() {
        let rows = frame_rows(BorderStyle {
            top: LineStyle::Double,
            rounded_corners: true,
            ..Default::default()
        });
        assert!(rows[0].starts_with('╒'), "{}", rows[0]);
        assert!(rows[0].ends_with('╕'), "{}", rows[0]);
        assert_eq!(rows[1], "││");
        assert_eq!(rows[2], "╰────────╯");
    }

    #[test]
    fn all_double_border() {
        let rows = frame_rows(BorderStyle {
            top: LineStyle::Double,
            right: LineStyle::Double,
            bottom: LineStyle::Double,
            left: LineStyle::Double,
            rounded_corners: true,
        });
        assert!(rows[0].starts_with('╔'), "{}", rows[0]);
        assert!(rows[0].ends_with('╗'), "{}", rows[0]);
        assert_eq!(rows[1], "║║");
        assert_eq!(rows[2], "╚════════╝");
    }

    #[test]
    fn heavy_and_double_corner_falls_back_to_the_horizontal_arm() {
        let rows = frame_rows(BorderStyle {
            top: LineStyle::Double,
            right: LineStyle::Heavy,
            bottom: LineStyle::Heavy,
            left: LineStyle::Heavy,
            rounded_corners: false,
        });
        assert!(rows[0].starts_with('╔'), "{}", rows[0]);
        assert!(rows[0].ends_with('╗'), "{}", rows[0]);
        assert_eq!(rows[1], "┃┃");
        assert_eq!(rows[2], "┗━━━━━━━━┛");
    }

    #[test]
    fn dashed_border_uses_light_corners() {
        let rows = frame_rows(BorderStyle {
            top: LineStyle::Dashed,
            right: LineStyle::Dashed,
            bottom: LineStyle::Dashed,
            left: LineStyle::Dashed,
            rounded_corners: false,
        });
        assert!(rows[0].starts_with('┌'), "{}", rows[0]);
        assert_eq!(rows[1], "┆┆");
        assert_eq!(rows[2], "└┄┄┄┄┄┄┄┄┘");
    }

    #[test]
    fn frameless_title_style_left_aligns_title_and_fills_with_rule() {
        let mut frame = pane_frame_with(false, false, 16);
        frame.title = "termflow".to_owned();
        frame.should_draw_pane_frames = false;
        frame.frameless_title_fills_width = true;

        let text = characters_to_string(&frame.render_one_line_title().unwrap());
        let rule = boundary_type::HORIZONTAL;
        assert_eq!(
            text,
            format!("{rule} termflow {rule}{rule}{rule}{rule}{rule}")
        );
    }

    #[test]
    fn frameless_title_without_fill_keeps_centered_title() {
        let mut frame = pane_frame_with(false, false, 16);
        frame.title = "termflow".to_owned();
        frame.should_draw_pane_frames = false;

        let text = characters_to_string(&frame.render_one_line_title().unwrap());
        assert_eq!(text, "    termflow    ");
    }

    #[test]
    fn attention_recolors_titles_without_changing_text_or_selection_style() {
        for active in [false, true] {
            for mode in [
                PaneTitleMode::Normal,
                PaneTitleMode::Scroll,
                PaneTitleMode::Search,
                PaneTitleMode::Command("command"),
            ] {
                for cols in [1, 4, 16, 40] {
                    let mut frame = pane_frame_with(false, false, cols);
                    frame.title = "shiny 日本語".to_owned();
                    frame.should_draw_pane_frames = false;
                    frame.acme_title = true;
                    frame.is_main_client = active;
                    frame.title_mode = mode;
                    let normal = frame.render_one_line_title().unwrap();
                    frame.has_attention = true;
                    let highlighted = frame.render_one_line_title().unwrap();
                    assert_eq!(normal.len(), highlighted.len());
                    for (before, after) in normal.iter().zip(&highlighted) {
                        assert_eq!(before.character, after.character);
                        assert_eq!(before.width(), after.width());
                        assert_eq!(before.styles.bold, after.styles.bold);
                        assert_eq!(before.styles.underline, after.styles.underline);
                        assert_eq!(after.styles.background, Some(ATTENTION_BACKGROUND));
                        assert_eq!(after.styles.foreground, Some(ATTENTION_FOREGROUND));
                    }
                    frame.has_attention = false;
                    assert_eq!(normal, frame.render_one_line_title().unwrap());
                }
            }
        }
    }

    #[test]
    fn attention_highlights_collapsed_stack_entries() {
        let mut frame = pane_frame_with(false, false, 40);
        let entry = StackListEntry {
            width: 20,
            label: "shiny".to_owned(),
            is_selected: false,
            is_emphasized: false,
            stack_is_focused: false,
            is_in_row: false,
        };
        let normal = frame.render_stack_list_entry(&entry);
        frame.has_attention = true;
        let highlighted = frame.render_stack_list_entry(&entry);
        assert_eq!(
            characters_to_string(&normal),
            characters_to_string(&highlighted)
        );
        assert!(highlighted
            .iter()
            .all(|c| c.styles.background == Some(ATTENTION_BACKGROUND)));
    }

    #[test]
    fn acme_command_title_keeps_the_controls_and_uses_the_steel_blue_palette() {
        let mut frame = pane_frame_with(false, false, 28);
        frame.title = "backend".to_owned();
        frame.should_draw_pane_frames = false;
        frame.acme_title = true;
        frame.title_status = PaneTitleStatus {
            display_wrap_enabled: Some(true),
            spinner: Some('⠋'),
        };
        let normal = frame.render_one_line_title().unwrap();
        frame.scroll_position = (24, 180);
        let scroll = frame.render_one_line_title().unwrap();

        frame.title_mode = PaneTitleMode::Command("command");
        let command = frame.render_one_line_title().unwrap();
        assert_eq!(
            characters_to_string(&command),
            " ■ backend  command     ↩ ⠋ "
        );
        assert_eq!(command[3].styles.bold, Some(AnsiCode::On));
        assert_eq!(command[12].styles.bold, Some(AnsiCode::Reset));
        for (title, background) in [
            (&normal, ACME_TITLE_BACKGROUND),
            (&scroll, MODE_TITLE_BACKGROUND),
            (&command, AnsiCode::RgbCode((0xe1, 0xea, 0xff))),
        ] {
            assert!(title
                .iter()
                .all(|cell| cell.styles.background == Some(background)));
            assert_eq!(title[1].character, ACME_ACTIVE_TITLE_BUTTON);
            assert_eq!(title[24].character, ACME_WRAP_ENABLED_INDICATOR);
            assert_eq!(title[26].character, '⠋');
        }
        assert_eq!(
            command[12].styles.foreground,
            Some(AnsiCode::RgbCode((0x30, 0x4c, 0x83)))
        );
    }

    #[test]
    fn narrow_acme_command_title_drops_the_label_before_the_controls() {
        let mut frame = pane_frame_with(false, false, 14);
        frame.title = "backend".to_owned();
        frame.should_draw_pane_frames = false;
        frame.acme_title = true;
        frame.title_mode = PaneTitleMode::Command("command");
        frame.title_status.display_wrap_enabled = Some(true);

        let title = frame.render_one_line_title().unwrap();
        assert_eq!(characters_to_string(&title), " ■ backend↩   ");
        assert!(title
            .iter()
            .all(|cell| cell.styles.background == Some(ACME_COMMAND_BACKGROUND)));
    }

    #[test]
    fn acme_title_background_matches_reference_shade() {
        assert_eq!(ACME_TITLE_BACKGROUND, AnsiCode::RgbCode((0xdd, 0xf7, 0xff)));
    }

    #[test]
    fn acme_active_title_uses_underlined_bold_blue_text_and_matching_button() {
        let mut frame = pane_frame_with(false, false, 16);
        frame.title = "termflow".to_owned();
        frame.should_draw_pane_frames = false;
        frame.acme_title = true;

        let title_line = frame.render_one_line_title().unwrap();
        let text = characters_to_string(&title_line);
        assert_eq!(text, " ■ termflow     ");
        assert_eq!(title_line[1].character, ACME_ACTIVE_TITLE_BUTTON);
        assert_eq!(
            title_line[1].styles.foreground,
            Some(ACME_ACTIVE_TITLE_FOREGROUND)
        );
        assert_eq!(
            title_line[3].styles.foreground,
            Some(ACME_ACTIVE_TITLE_FOREGROUND)
        );
        assert_eq!(title_line[3].styles.bold, Some(AnsiCode::On));
        assert_eq!(
            title_line[15].styles.background,
            Some(ACME_TITLE_BACKGROUND)
        );
        assert_eq!(
            title_line[15].styles.underline,
            Some(AnsiCode::Underline(None))
        );
    }

    #[test]
    fn acme_find_prompt_keeps_query_end_and_caret_visible_beside_wrap_indicator() {
        let mut frame =
            pane_frame_with(false, false, 20).with_find_query(Some("long query界"), None);
        frame.should_draw_pane_frames = false;
        frame.acme_title = true;
        frame.title_status.display_wrap_enabled = Some(true);

        let text = characters_to_string(&frame.render_one_line_title().unwrap());
        assert_eq!(text, " ■ find: …ery界▏↩   ");
        assert_eq!(graphemes::display_width(&text), 20);
    }

    #[test]
    fn find_prompt_keeps_a_plain_status_next_to_the_caret() {
        let render = |query, status, width| {
            let mut title = vec![];
            append_find_prompt(
                &mut title,
                query,
                Some(status),
                &RcCharacterStyles::reset(),
                width,
            );
            characters_to_string(&title)
        };
        for (query, status, expected) in [
            ("warn", SearchStatus::MatchCount(1), "find: warn▏  1 match"),
            (
                "error|warn",
                SearchStatus::MatchCount(12),
                "find: error|warn▏  12 matches",
            ),
            (
                "absent",
                SearchStatus::MatchCount(0),
                "find: absent▏  no matches",
            ),
            (
                "(abc",
                SearchStatus::InvalidRegex,
                "find: (abc▏  invalid regex",
            ),
        ] {
            assert_eq!(render(query, status, 40), expected);
        }
        assert_eq!(
            render("long query", SearchStatus::MatchCount(12), 13),
            "find: …ry▏ 12"
        );
        assert_eq!(
            render("(abc", SearchStatus::InvalidRegex, 13),
            "find: (abc▏ !"
        );
    }

    #[test]
    fn find_label_and_status_are_muted_without_dimming_the_expression() {
        for acme in [true, false] {
            let mut frame = pane_frame_with(false, false, 40)
                .with_find_query(Some("abc|xyz"), Some(SearchStatus::MatchCount(12)));
            frame.acme_title = acme;
            frame.should_draw_pane_frames = !acme;
            frame.title_mode = PaneTitleMode::Search;

            let title = frame.render_one_line_title().unwrap();
            assert!(characters_to_string(&title).contains("find: abc|xyz▏  12 matches"));
            for (character, color, bold) in [
                ('f', FIND_LABEL_FOREGROUND, AnsiCode::Reset),
                ('a', SEARCH_MATCH_FOREGROUND, AnsiCode::On),
                ('▏', SEARCH_MATCH_FOREGROUND, AnsiCode::On),
                ('1', FIND_LABEL_FOREGROUND, AnsiCode::Reset),
            ] {
                let cell = title
                    .iter()
                    .find(|cell| cell.character == character)
                    .unwrap();
                assert_eq!(cell.styles.foreground, Some(color));
                assert_eq!(cell.styles.bold, Some(bold));
                assert_eq!(cell.styles.background, Some(SEARCH_MATCH_BACKGROUND));
            }
        }
    }

    #[test]
    fn search_titles_use_match_colors_even_in_scrollback() {
        for acme in [true, false] {
            let mut frame = pane_frame_with(false, false, 32);
            frame.acme_title = acme;
            frame.should_draw_pane_frames = !acme;
            frame.scroll_position = (3, 12);
            frame.title = "look: error".to_owned();
            frame.title_mode = PaneTitleMode::Search;
            frame.title_status.display_wrap_enabled = Some(true);

            for query in [None, Some("error|warn")] {
                frame = frame.with_find_query(query, None);
                let title = frame.render_one_line_title().unwrap();
                let text = characters_to_string(&title);
                assert!(text.contains(if query.is_some() {
                    "find: error|warn▏"
                } else {
                    "look: error"
                }));
                assert!(title
                    .iter()
                    .all(|c| c.styles.background == Some(SEARCH_MATCH_BACKGROUND)));
                let query_character = if query.is_some() { '▏' } else { 'l' };
                let query_cell = title
                    .iter()
                    .find(|cell| cell.character == query_character)
                    .unwrap();
                assert_eq!(query_cell.styles.foreground, Some(SEARCH_MATCH_FOREGROUND));
                if acme {
                    assert_eq!(title[1].styles.foreground, Some(SEARCH_MATCH_FOREGROUND));
                    let wrap = title
                        .iter()
                        .find(|c| c.character == ACME_WRAP_ENABLED_INDICATOR)
                        .unwrap();
                    assert_eq!(wrap.styles.foreground, Some(SEARCH_MATCH_FOREGROUND));
                }
            }

            frame = frame.with_find_query(None, None);
            frame.title_mode = PaneTitleMode::Normal;
            let title = frame.render_one_line_title().unwrap();
            assert_eq!(title[0].styles.background, Some(MODE_TITLE_BACKGROUND));
        }
    }

    #[test]
    fn acme_scroll_mode_highlights_active_title_with_mode_colors() {
        let mut frame = pane_frame_with(false, false, 16);
        frame.title = "termflow".to_owned();
        frame.should_draw_pane_frames = false;
        frame.acme_title = true;
        frame.title_mode = PaneTitleMode::Scroll;

        let title_line = frame.render_one_line_title().unwrap();
        assert_eq!(characters_to_string(&title_line), " ■ termflow     ");
        assert_eq!(
            title_line[1].styles.foreground,
            Some(ACTIVE_MODE_TITLE_FOREGROUND)
        );
        assert_eq!(
            title_line[3].styles.foreground,
            Some(ACTIVE_MODE_TITLE_FOREGROUND)
        );
        assert_eq!(title_line[3].styles.bold, Some(AnsiCode::On));
        assert_eq!(
            title_line[15].styles.background,
            Some(MODE_TITLE_BACKGROUND)
        );
    }

    #[test]
    fn scroll_mode_highlights_full_frame_pane_title_with_mode_colors() {
        let mut frame = pane_frame_with(false, false, 16);
        frame.title = "termflow".to_owned();
        frame.title_mode = PaneTitleMode::Scroll;

        let title_line = frame.render_one_line_title().unwrap();
        assert_eq!(title_line[1].styles.background, Some(MODE_TITLE_BACKGROUND));
        assert_eq!(
            title_line[3].styles.foreground,
            Some(ACTIVE_MODE_TITLE_FOREGROUND)
        );
        assert_eq!(title_line[3].styles.bold, Some(AnsiCode::On));
        assert_eq!(title_line[0].styles.background, Some(MODE_TITLE_BACKGROUND));
    }

    #[test]
    fn scrolled_pane_highlights_title_even_without_client_mode_flag() {
        let mut frame = pane_frame_with(false, false, 16);
        frame.title = "termflow".to_owned();
        frame.scroll_position = (3, 12);

        let title_line = frame.render_one_line_title().unwrap();
        assert_eq!(title_line[0].styles.background, Some(MODE_TITLE_BACKGROUND));
        assert_eq!(
            title_line[3].styles.foreground,
            Some(ACTIVE_MODE_TITLE_FOREGROUND)
        );
    }

    #[test]
    fn acme_inactive_title_uses_underlined_hollow_muted_blue_button_and_text() {
        let mut frame = pane_frame_with(false, false, 16);
        frame.title = "termflow".to_owned();
        frame.is_main_client = false;
        frame.should_draw_pane_frames = false;
        frame.acme_title = true;

        let title_line = frame.render_one_line_title().unwrap();
        let text = characters_to_string(&title_line);
        assert_eq!(text, " □ termflow     ");
        assert_eq!(title_line[1].character, ACME_INACTIVE_TITLE_BUTTON);
        assert_eq!(
            title_line[1].styles.foreground,
            Some(ACME_INACTIVE_TITLE_FOREGROUND)
        );
        assert_eq!(title_line[1].styles.bold, Some(AnsiCode::Reset));
        assert_eq!(
            title_line[3].styles.foreground,
            Some(ACME_INACTIVE_TITLE_FOREGROUND)
        );
        assert_eq!(title_line[3].styles.bold, Some(AnsiCode::Reset));
        assert_eq!(
            title_line[15].styles.background,
            Some(ACME_TITLE_BACKGROUND)
        );
        assert_eq!(
            title_line[15].styles.underline,
            Some(AnsiCode::Underline(None))
        );
    }

    #[test]
    fn acme_title_status_renders_right_aligned_with_button_foreground() {
        let mut frame = pane_frame_with(false, false, 16);
        frame.title = "termflow".to_owned();
        frame.is_main_client = false;
        frame.should_draw_pane_frames = false;
        frame.acme_title = true;
        frame.title_status.spinner = Some('⠋');

        let title_line = frame.render_one_line_title().unwrap();
        assert_eq!(characters_to_string(&title_line), " □ termflow   ⠋ ");
        assert_eq!(title_line[14].character, '⠋');
        assert_eq!(
            title_line[14].styles.foreground,
            Some(ACME_INACTIVE_TITLE_FOREGROUND)
        );
        assert_eq!(
            title_line[15].styles.background,
            Some(ACME_TITLE_BACKGROUND)
        );

        frame.content_offset = Offset {
            right: 1,
            ..Default::default()
        };
        let (chunks, _) = frame.render().unwrap();
        assert_eq!(
            characters_to_string(&chunks[0].terminal_characters),
            " □ termflow  ⠋ "
        );

        frame.is_main_client = true;
        let active_title_line = frame.render_one_line_title().unwrap();
        assert_eq!(
            active_title_line[14].styles.foreground,
            Some(ACME_ACTIVE_TITLE_FOREGROUND)
        );
    }

    #[test]
    fn acme_title_wrap_indicator_uses_state_symbol_and_color() {
        let mut frame = pane_frame_with(false, false, 16);
        frame.title = "termflow".to_owned();
        frame.should_draw_pane_frames = false;
        frame.acme_title = true;
        frame.title_status = PaneTitleStatus {
            display_wrap_enabled: Some(true),
            spinner: Some('⠋'),
        };

        let title_line = frame.render_one_line_title().unwrap();
        assert_eq!(characters_to_string(&title_line), " ■ termflow ↩ ⠋ ");
        assert_eq!(title_line[12].character, ACME_WRAP_ENABLED_INDICATOR);
        assert_eq!(title_line[12].styles.bold, Some(AnsiCode::On));
        assert_eq!(title_line[12].styles.dim, Some(AnsiCode::Reset));
        assert_eq!(
            title_line[12].styles.underline,
            Some(AnsiCode::Underline(None))
        );
        assert_eq!(
            title_line[12].styles.foreground,
            Some(ACME_ACTIVE_TITLE_FOREGROUND)
        );

        frame.title_status.display_wrap_enabled = Some(false);
        let title_line = frame.render_one_line_title().unwrap();
        assert_eq!(title_line[12].character, ACME_WRAP_DISABLED_INDICATOR);
        assert_eq!(title_line[12].styles.bold, Some(AnsiCode::On));
        assert_eq!(title_line[12].styles.dim, Some(AnsiCode::Reset));
        assert_eq!(
            title_line[12].styles.underline,
            Some(AnsiCode::Underline(None))
        );
        assert_eq!(
            title_line[12].styles.foreground,
            Some(ACME_ACTIVE_TITLE_FOREGROUND)
        );

        frame.is_main_client = false;
        let inactive_title_line = frame.render_one_line_title().unwrap();
        assert_eq!(
            inactive_title_line[12].styles.foreground,
            Some(ACME_INACTIVE_TITLE_FOREGROUND)
        );
    }

    #[test]
    fn acme_title_wrap_indicator_click_target_is_the_indicator_cell() {
        assert_eq!(pane_title_wrap_indicator_column(16, 1), Some(12));
        assert_eq!(pane_title_wrap_indicator_column(4, 1), Some(0));
        assert_eq!(pane_title_wrap_indicator_column(3, 1), None);
    }

    #[test]
    fn acme_title_hover_does_not_change_focus_styling() {
        let mut frame = pane_frame_with(false, false, 16);
        frame.title = "termflow".to_owned();
        frame.mouse_is_hovering_over_pane = true;
        frame.should_draw_pane_frames = false;
        frame.acme_title = true;

        let active_title_line = frame.render_one_line_title().unwrap();
        assert_eq!(
            active_title_line[15].styles.background,
            Some(ACME_TITLE_BACKGROUND)
        );
        assert_eq!(active_title_line[1].character, ACME_ACTIVE_TITLE_BUTTON);

        frame.is_main_client = false;
        let inactive_title_line = frame.render_one_line_title().unwrap();
        assert_eq!(
            inactive_title_line[15].styles.background,
            Some(ACME_TITLE_BACKGROUND)
        );
        assert_eq!(inactive_title_line[1].character, ACME_INACTIVE_TITLE_BUTTON);
        assert_eq!(
            inactive_title_line[1].styles.foreground,
            Some(ACME_INACTIVE_TITLE_FOREGROUND)
        );
        assert_eq!(inactive_title_line[3].styles.bold, Some(AnsiCode::Reset));
    }

    #[test]
    fn frameless_title_can_render_on_previous_row() {
        let mut frame = pane_frame_with(false, false, 16);
        frame.title = "termflow".to_owned();
        frame.geom.y = 5;
        frame.should_draw_pane_frames = false;
        frame.frameless_title_fills_width = true;
        frame.frameless_title_on_previous_line = true;

        let (chunks, _) = frame.render().unwrap();
        assert_eq!(chunks[0].y, 4);
    }

    #[test]
    fn help_text_full_includes_ctrl_scroll_when_enabled_for_tiled_pane() {
        let frame = pane_frame_with(true, false, 80);
        let (chars, _) = frame.help_text_version_full(80).unwrap();
        let text = characters_to_string(&chars);
        assert!(text.contains("Ctrl <MouseScroll>"));
        assert!(text.contains("<drag borders>"));
    }

    #[test]
    fn help_text_full_omits_ctrl_scroll_when_disabled_for_tiled_pane() {
        let frame = pane_frame_with(false, false, 80);
        let (chars, _) = frame.help_text_version_full(80).unwrap();
        let text = characters_to_string(&chars);
        assert!(!text.contains("MouseScroll"));
        assert!(text.contains("<drag borders> to resize"));
    }

    #[test]
    fn help_text_full_includes_ctrl_scroll_when_enabled_for_floating_pane() {
        let frame = pane_frame_with(true, true, 80);
        let (chars, _) = frame.help_text_version_full(80).unwrap();
        let text = characters_to_string(&chars);
        assert!(text.contains("Ctrl <MouseScroll>"));
        assert!(text.contains("Ctrl <drag borders>"));
    }

    #[test]
    fn help_text_full_omits_ctrl_scroll_when_disabled_for_floating_pane() {
        let frame = pane_frame_with(false, true, 80);
        let (chars, _) = frame.help_text_version_full(80).unwrap();
        let text = characters_to_string(&chars);
        assert!(!text.contains("MouseScroll"));
        assert!(text.contains("Ctrl <drag borders> to resize"));
    }

    #[test]
    fn help_text_medium_omits_ctrl_scroll_when_disabled() {
        let frame = pane_frame_with(false, false, 40);
        let (chars, _) = frame.help_text_version_medium(40).unwrap();
        let text = characters_to_string(&chars);
        assert!(!text.contains("MouseScroll"));
        assert!(text.contains("<drag borders> resize"));
    }

    #[test]
    fn help_text_short_omits_ctrl_scroll_when_disabled() {
        let frame = pane_frame_with(false, false, 20);
        let (chars, _) = frame.help_text_version_short(20).unwrap();
        let text = characters_to_string(&chars);
        assert!(!text.contains("MouseScroll"));
        assert!(text.contains("<drag borders>"));
    }
}
