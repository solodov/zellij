use super::super::TerminalPane;
use crate::panes::kitty_graphics::KittyImageStore;
use crate::panes::sixel::SixelImageStore;
use crate::panes::{LinkHandler, SearchStatus};
use crate::tab::Pane;
use insta::assert_snapshot;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use zellij_utils::data::{Palette, Style};
use zellij_utils::pane_size::PaneGeom;
use zellij_utils::position::Position;

fn read_fixture() -> Vec<u8> {
    let mut path_to_file = std::path::PathBuf::new();
    path_to_file.push("../src");
    path_to_file.push("tests");
    path_to_file.push("fixtures");
    path_to_file.push("grid_copy");
    std::fs::read(path_to_file)
        .unwrap_or_else(|_| panic!("could not read fixture ../src/tests/fixtures/grid_copy"))
}

fn create_pane() -> TerminalPane {
    let mut fake_win_size = PaneGeom::default();
    fake_win_size.cols.set_inner(121);
    fake_win_size.rows.set_inner(20);

    let pid = 1;
    let style = Style::default();
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let mut terminal_pane = TerminalPane::new(
        pid,
        fake_win_size,
        style,
        0,
        String::new(),
        Rc::new(RefCell::new(LinkHandler::new())),
        Rc::new(RefCell::new(None)),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        Rc::new(RefCell::new(Palette::default())),
        terminal_emulator_color_codes,
        None,
        None,
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
        None,
    ); // 0 is the pane index
    let content = read_fixture();
    terminal_pane.handle_pty_bytes(content);
    terminal_pane
}

#[test]
pub fn searching_inside_a_viewport() {
    let mut terminal_pane = create_pane();
    terminal_pane.update_search_term("tortor");
    assert_snapshot!(
        "grid_copy_tortor_highlighted",
        format!("{:?}", terminal_pane.grid)
    );
    terminal_pane.search_up();
    // snapshot-size optimization: We use a named one here to de-duplicate
    assert_snapshot!(
        "grid_copy_search_cursor_at_bottom",
        format!("{:?}", terminal_pane.grid)
    );
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_search_cursor_at_second",
        format!("{:?}", terminal_pane.grid)
    );
}

#[test]
pub fn searching_scroll_viewport() {
    let mut terminal_pane = create_pane();
    terminal_pane.update_search_term("tortor");
    terminal_pane.search_up();
    // snapshot-size optimization: We use a named one here to de-duplicate
    assert_snapshot!(
        "grid_copy_search_cursor_at_bottom",
        format!("{:?}", terminal_pane.grid)
    );
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_search_cursor_at_second",
        format!("{:?}", terminal_pane.grid)
    );
    // Scroll away
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_search_scrolled_up",
        format!("{:?}", terminal_pane.grid)
    );
}

#[test]
pub fn searching_with_wrap() {
    let mut terminal_pane = create_pane();
    // Searching for "tortor"
    terminal_pane.update_search_term("tortor");
    // Selecting the last place tortor was found
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_search_cursor_at_bottom",
        format!("{:?}", terminal_pane.grid)
    );
    // Search backwards again
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_search_cursor_at_second",
        format!("{:?}", terminal_pane.grid)
    );
    terminal_pane.search_down();
    assert_snapshot!(
        "grid_copy_search_cursor_at_bottom",
        format!("{:?}", terminal_pane.grid)
    );
    // Searching forward again should do nothing here
    terminal_pane.search_down();
    assert_snapshot!(
        "grid_copy_search_cursor_at_bottom",
        format!("{:?}", terminal_pane.grid)
    );
    // Only after wrapping search is active, do we actually jump in the scroll buffer
    terminal_pane.toggle_search_wrap();
    terminal_pane.search_down();
    assert_snapshot!(
        "grid_copy_search_cursor_at_top",
        format!("{:?}", terminal_pane.grid)
    );

    // Deactivate wrap again
    terminal_pane.toggle_search_wrap();
    // Should be a no-op again
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_search_cursor_at_top",
        format!("{:?}", terminal_pane.grid)
    );

    // Re-activate wrap again
    terminal_pane.toggle_search_wrap();
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_search_cursor_at_bottom",
        format!("{:?}", terminal_pane.grid)
    );
}

#[test]
pub fn searching_case_insensitive() {
    let mut terminal_pane = create_pane();
    terminal_pane.update_search_term("quam");
    assert_snapshot!(
        "grid_copy_quam_highlighted",
        format!("{:?}", terminal_pane.grid)
    );

    // sensitivity off
    terminal_pane.toggle_search_case_sensitivity();

    assert_snapshot!(
        "grid_copy_quam_insensitive_highlighted",
        format!("{:?}", terminal_pane.grid)
    );

    // sensitivity on
    terminal_pane.toggle_search_case_sensitivity();

    assert_snapshot!(
        "grid_copy_quam_highlighted",
        format!("{:?}", terminal_pane.grid)
    );

    // Select one and check that we keep the current selection,
    // if it wasn't one that vanished
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_quam_highlighted_cursor_bottom",
        format!("{:?}", terminal_pane.grid)
    );

    // sensitivity off
    terminal_pane.toggle_search_case_sensitivity();

    assert_snapshot!(
        "grid_copy_quam_insensitive_cursor_bottom",
        format!("{:?}", terminal_pane.grid)
    );

    // sensitivity on
    terminal_pane.toggle_search_case_sensitivity();

    assert_snapshot!(
        "grid_copy_quam_highlighted_cursor_bottom",
        format!("{:?}", terminal_pane.grid)
    );

    // sensitivity off
    terminal_pane.toggle_search_case_sensitivity();

    // Selecting the case insensitive result
    terminal_pane.search_up();
    terminal_pane.search_up();
    terminal_pane.search_up();
    terminal_pane.search_up();
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_quam_insensitive_selection",
        format!("{:?}", terminal_pane.grid)
    );

    // sensitivity on
    terminal_pane.toggle_search_case_sensitivity();
    // Now the selected result vanished and we should be back at
    // the beginning
    assert_snapshot!(
        "grid_copy_quam_highlighted",
        format!("{:?}", terminal_pane.grid)
    );
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_quam_highlighted_cursor_bottom",
        format!("{:?}", terminal_pane.grid)
    );
}

#[test]
pub fn searching_inside_and_scroll() {
    let fake_client_id = 1;
    let mut terminal_pane = create_pane();
    terminal_pane.update_search_term("quam");
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_quam_highlighted_cursor_bottom",
        format!("{:?}", terminal_pane.grid)
    );
    assert_eq!(
        terminal_pane.grid.search_results.active.as_ref(),
        terminal_pane.grid.search_results.selections.last()
    );
    // Scrolling up until a new search result appears
    terminal_pane.scroll_up(4, fake_client_id);

    // Scrolling back down should give the same result as before
    terminal_pane.scroll_down(4, fake_client_id);
    assert_eq!(
        terminal_pane.grid.search_results.active.as_ref(),
        terminal_pane.grid.search_results.selections.last()
    );
    assert_snapshot!(
        "grid_copy_quam_highlighted_cursor_bottom",
        format!("{:?}", terminal_pane.grid)
    );

    // Scrolling up until a the active marker goes out of view
    terminal_pane.scroll_up(5, fake_client_id);
    assert_eq!(terminal_pane.grid.search_results.active, None);

    terminal_pane.scroll_down(5, fake_client_id);
    assert_eq!(
        terminal_pane.grid.search_results.active.as_ref(),
        terminal_pane.grid.search_results.selections.last()
    );
    assert_snapshot!(
        "grid_copy_quam_highlighted_cursor_bottom",
        format!("{:?}", terminal_pane.grid)
    );
}

#[test]
pub fn searching_and_resize() {
    let mut terminal_pane = create_pane();
    terminal_pane.update_search_term("tortor");
    assert_snapshot!(
        "grid_copy_tortor_highlighted",
        format!("{:?}", terminal_pane.grid)
    );

    // Highlights should still be there, if pane gets resized
    terminal_pane.grid.change_size(20, 150);
    assert_snapshot!(
        "grid_copy_tortor_highlighted_wide",
        format!("{:?}", terminal_pane.grid)
    );

    terminal_pane.grid.change_size(20, 80);
    assert_snapshot!(
        "grid_copy_tortor_highlighted_narrow",
        format!("{:?}", terminal_pane.grid)
    );
}

#[test]
pub fn searching_across_line_wrap() {
    let mut terminal_pane = create_pane();
    terminal_pane.update_search_term("aliquam sem fringilla");
    // Spread across two lines
    terminal_pane.grid.change_size(30, 60);
    assert_snapshot!(
        "grid_copy_multiline_highlighted",
        format!("{:?}", terminal_pane.grid)
    );

    // Spread across 4 lines
    terminal_pane.grid.change_size(40, 4);
    assert_snapshot!(
        "grid_copy_multiline_highlighted_narrow",
        format!("{:?}", terminal_pane.grid)
    );

    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_multiline_selected_narrow",
        format!("{:?}", terminal_pane.grid)
    );

    // Wrap on
    terminal_pane.toggle_search_wrap();
    terminal_pane.search_down();
    assert_snapshot!(
        "grid_copy_multiline_selected_wrap_narrow",
        format!("{:?}", terminal_pane.grid)
    );

    // Wrap off
    terminal_pane.toggle_search_wrap();
    // Don't forget the current selection
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_multiline_selected_wrap_narrow",
        format!("{:?}", terminal_pane.grid)
    );

    // Wrap on
    terminal_pane.toggle_search_wrap();
    terminal_pane.search_up();
    assert_snapshot!(
        "grid_copy_multiline_selected_narrow",
        format!("{:?}", terminal_pane.grid)
    );
}

#[test]
pub fn searching_whole_word() {
    let mut terminal_pane = create_pane();
    terminal_pane.update_search_term("quam");
    assert_snapshot!(
        "grid_copy_quam_highlighted",
        format!("{:?}", terminal_pane.grid)
    );

    terminal_pane.toggle_search_whole_words();
    assert_snapshot!(
        "grid_copy_quam_whole_word_only",
        format!("{:?}", terminal_pane.grid)
    );

    terminal_pane.toggle_search_whole_words();
    assert_snapshot!(
        "grid_copy_quam_highlighted",
        format!("{:?}", terminal_pane.grid)
    );
}

#[test]
pub fn searching_whole_word_across_line_wrap() {
    let mut terminal_pane = create_pane();
    terminal_pane.handle_pty_bytes(
        "a:--:aaaaaaaaa:--:--:--:aaaaaaaaaaa:--: :--: :--: aaa :--::--: aaa"
            .as_bytes()
            .to_vec(),
    );
    terminal_pane.grid.change_size(20, 5);
    terminal_pane.update_search_term(":--:");
    assert_snapshot!(
        "grid_copy_multiline_not_whole_word",
        format!("{:?}", terminal_pane.grid)
    );

    terminal_pane.toggle_search_whole_words();
    assert_snapshot!(
        "grid_copy_multiline_whole_word",
        format!("{:?}", terminal_pane.grid)
    );
}

#[test]
pub fn searching_whole_word_case_insensitive() {
    let mut terminal_pane = create_pane();
    terminal_pane.update_search_term("quam");
    assert_snapshot!(
        "grid_copy_quam_highlighted",
        format!("{:?}", terminal_pane.grid)
    );

    terminal_pane.toggle_search_whole_words();
    assert_snapshot!(
        "grid_copy_quam_whole_word_only",
        format!("{:?}", terminal_pane.grid)
    );

    terminal_pane.toggle_search_case_sensitivity();
    assert_snapshot!(
        "grid_copy_quam_whole_word_case_insensitive",
        format!("{:?}", terminal_pane.grid)
    );

    terminal_pane.toggle_search_whole_words();
    assert_snapshot!(
        "grid_copy_quam_insensitive_highlighted",
        format!("{:?}", terminal_pane.grid)
    );

    terminal_pane.toggle_search_case_sensitivity();
    assert_snapshot!(
        "grid_copy_quam_highlighted",
        format!("{:?}", terminal_pane.grid)
    );
}

fn create_pane_with_content(content: &str, cols: usize) -> TerminalPane {
    let mut fake_win_size = PaneGeom::default();
    fake_win_size.cols.set_inner(cols);
    fake_win_size.rows.set_inner(10);
    let mut terminal_pane = TerminalPane::new(
        1,
        fake_win_size,
        Style::default(),
        0,
        String::new(),
        Rc::new(RefCell::new(LinkHandler::new())),
        Rc::new(RefCell::new(None)),
        Rc::new(RefCell::new(SixelImageStore::default())),
        Rc::new(RefCell::new(KittyImageStore::default())),
        Rc::new(RefCell::new(Palette::default())),
        Rc::new(RefCell::new(HashMap::new())),
        None,
        None,
        false,
        true,
        true,
        true,
        false,
        None,
    );
    terminal_pane.handle_pty_bytes(content.as_bytes().to_vec());
    terminal_pane
}

fn found_ranges(terminal_pane: &TerminalPane) -> Vec<((isize, usize), (isize, usize))> {
    terminal_pane
        .grid
        .search_results
        .selections
        .iter()
        .map(|selection| {
            (
                (selection.start.line(), selection.start.column()),
                (selection.end.line(), selection.end.column()),
            )
        })
        .collect()
}

#[test]
fn find_keeps_the_active_highlight_when_paging_away_and_back() {
    let content = format!("hit older\r\n{}hit newer\r\n", "filler\r\n".repeat(11));
    for query in [r"^hit \w+", r"\m^hit \w+\n"] {
        let mut pane = create_pane_with_content(&content, 40);
        pane.start_find();
        pane.update_search_term(query);
        let active = pane.grid.search_results.active.expect("newer match");

        pane.scroll_up(9, 1);
        assert!(pane.grid.search_results.active.is_none());
        assert!(
            !found_ranges(&pane).is_empty(),
            "the older match still highlights"
        );
        pane.scroll_down(9, 1);

        assert_eq!(pane.grid.search_results.active, Some(active), "{query}");
        pane.search_up();
        assert!(
            pane.grid.dump_screen(false).contains("hit older"),
            "{query}"
        );
        assert!(pane.grid.search_results.active.is_some());
    }
}

#[test]
fn prev_and_next_match_continue_from_the_active_match_even_after_paging_away() {
    let filler = "filler\r\n".repeat(14);
    let content = format!("hit oldest\r\n{filler}hit middle\r\n{filler}hit newest\r\n");
    for query in [Some(r"^hit \w+"), Some(r"\m^hit \w+\n"), None] {
        let mut pane = create_pane_with_content(&content, 40);
        let active_row = |pane: &TerminalPane| {
            let active = pane
                .grid
                .search_results
                .active
                .expect("visible active match");
            let viewport_start = pane.grid.find_viewport_end() - pane.grid.viewport.len() as u64;
            viewport_start.saturating_add_signed(active.start.line() as i64)
        };
        if let Some(query) = query {
            pane.start_find();
            pane.update_search_term(query);
        } else {
            // Look selects the match at the click position in the live viewport.
            pane.set_search_term_from_position("hit", &Position::new(8, 0), 1);
        }
        assert_eq!(active_row(&pane), 30, "{query:?}");
        pane.search_up();
        assert_eq!(active_row(&pane), 15, "{query:?}");

        pane.scroll_down(30, 1);
        assert!(pane.grid.search_results.active.is_none());
        pane.search_up();
        assert_eq!(active_row(&pane), 0, "{query:?}");

        pane.scroll_down(30, 1);
        assert!(pane.grid.search_results.active.is_none());
        pane.search_down();
        assert_eq!(active_row(&pane), 15, "{query:?}");

        pane.scroll_up(30, 1);
        assert!(pane.grid.search_results.active.is_none());
        pane.search_down();
        assert_eq!(active_row(&pane), 30, "{query:?}");
    }
}

#[test]
fn find_regex_respects_logical_line_boundaries_through_soft_wraps() {
    let mut pane = create_pane_with_content("abXcd12\r\nabXc\r\nd34", 5);
    pane.start_find();
    pane.update_search_term(r"^ab.cd[0-9]+$");
    assert_eq!(found_ranges(&pane), vec![((0, 0), (1, 2))]);
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(1))
    );
    pane.update_search_term("\0");
    pane.update_search_term(r"^12$");
    assert!(found_ranges(&pane).is_empty());
}

#[test]
fn find_recomputes_smart_case_as_the_query_changes_without_affecting_look() {
    let mut pane = create_pane_with_content("erroT errot ERROT Errot", 40);
    pane.start_find();
    pane.update_search_term("erro");
    let all_prefixes = vec![
        ((0, 0), (0, 4)),
        ((0, 6), (0, 10)),
        ((0, 12), (0, 16)),
        ((0, 18), (0, 22)),
    ];
    assert_eq!(found_ranges(&pane), all_prefixes);
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(4))
    );

    pane.update_search_term("T");
    assert_eq!(found_ranges(&pane), vec![((0, 0), (0, 5))]);
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(1))
    );

    pane.update_search_term("\u{7f}");
    assert_eq!(found_ranges(&pane), all_prefixes);

    pane.set_search_term_from_position("errot", &Position::new(0, 6), 1);
    assert_eq!(found_ranges(&pane), vec![((0, 6), (0, 11))]);
}

#[test]
fn find_smart_case_supports_unicode_and_yields_to_inline_regex_flags() {
    let mut pane = create_pane_with_content("é É", 40);
    pane.start_find();
    for (query, expected) in [
        ("é", vec![((0, 0), (0, 1)), ((0, 2), (0, 3))]),
        ("É", vec![((0, 2), (0, 3))]),
        ("(?-i)é", vec![((0, 0), (0, 1))]),
        ("(?i)É", vec![((0, 0), (0, 1)), ((0, 2), (0, 3))]),
    ] {
        pane.update_search_term("\0");
        pane.update_search_term(query);
        assert_eq!(found_ranges(&pane), expected, "{query}");
    }
}

#[test]
fn explicit_find_case_toggle_outlasts_query_edits_but_not_the_session() {
    let mut pane = create_pane_with_content("error ERROR Error", 40);
    pane.start_find();
    pane.update_search_term("err");
    pane.toggle_search_case_sensitivity();
    assert_eq!(found_ranges(&pane), vec![((0, 0), (0, 3))]);
    pane.update_search_term("or");
    assert_eq!(found_ranges(&pane), vec![((0, 0), (0, 5))]);

    pane.start_find();
    pane.update_search_term("error");
    assert_eq!(
        found_ranges(&pane),
        vec![((0, 0), (0, 5)), ((0, 6), (0, 11)), ((0, 12), (0, 17))]
    );
}

#[test]
fn multiline_find_is_opt_in_and_distinguishes_hard_breaks_from_soft_wraps() {
    let mut pane = create_pane_with_content("AB界cd\r\nnext\r\n\r\nEND\r\n\\m", 5);
    pane.start_find();
    pane.update_search_term(r"^ab界cd$\n^next$");
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(0))
    );

    pane.update_search_term("\0");
    pane.update_search_term(r"\m");
    assert_eq!(pane.grid.search_results.status(), None);

    pane.update_search_term(r"^ab界cd$\n^next$");
    assert_eq!(found_ranges(&pane), vec![((0, 0), (2, 4))]);

    pane.update_search_term("\0");
    pane.update_search_term(r"^ab.*?end$");
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(0))
    );

    pane.update_search_term("\0");
    pane.update_search_term(r"\m^ab.*?end$");
    assert_eq!(found_ranges(&pane), vec![((0, 0), (4, 3))]);
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(1))
    );

    pane.update_search_term("\0");
    pane.update_search_term(r"\m(?-s)^ab.*?end$");
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(0))
    );

    pane.update_search_term("\0");
    pane.update_search_term(r"\\m");
    assert_eq!(found_ranges(&pane), vec![((5, 0), (5, 2))]);
}

#[test]
fn multiline_dot_uses_the_first_possible_end_line_but_stays_greedy_within_it() {
    let mut pane = create_pane_with_content(
        "start\r\n\r\nend and end\r\nend\r\nstart end\r\nstart\r\nend",
        40,
    );
    pane.start_find();
    pane.update_search_term(r"\mstart.*end");
    assert_eq!(
        found_ranges(&pane),
        vec![((0, 0), (2, 11)), ((4, 0), (4, 9)), ((5, 0), (6, 3))]
    );

    pane.update_search_term("\0");
    pane.update_search_term(r"\mstart.*?end");
    assert_eq!(
        found_ranges(&pane),
        vec![((0, 0), (2, 3)), ((4, 0), (4, 9)), ((5, 0), (6, 3))]
    );

    pane.update_search_term("\0");
    pane.update_search_term(r"\m(?s)start.*end");
    assert_eq!(found_ranges(&pane), vec![((0, 0), (6, 3))]);
}

#[test]
fn multiline_dot_does_not_use_gap_edges_as_anchors_or_match_separators_on_their_own() {
    let mut pane = create_pane_with_content("start\r\nend", 40);
    pane.start_find();
    // The preferred match on "nd" bounds the cross-line search but must not turn "e"
    // into an end-of-line match.
    pane.update_search_term(r"\mstart.*e$|nd");
    assert_eq!(found_ranges(&pane), vec![((1, 1), (1, 3))]);

    for query in [r"\m.*", r"\m.+"] {
        pane.update_search_term("\0");
        pane.update_search_term(query);
        assert_eq!(
            found_ranges(&pane),
            vec![((0, 0), (0, 5)), ((1, 0), (1, 3))]
        );
    }
}

#[test]
fn multiline_find_navigates_from_the_scrolled_origin_in_both_directions() {
    let mut content = String::new();
    for n in 0..40 {
        if n % 10 == 0 {
            content.push_str("hit\r\nnext\r\n");
        } else {
            content.push_str("filler\r\n");
        }
    }
    let mut pane = create_pane_with_content(&content, 40);
    for _ in 0..12 {
        pane.grid.scroll_up_one_line();
    }
    let origin = pane.grid.find_viewport_end();
    let active_line = |pane: &TerminalPane| {
        let selection = pane.grid.search_results.active.unwrap();
        let start = pane.grid.find_viewport_end() - pane.grid.viewport.len() as u64;
        start.saturating_add_signed(selection.start.line() as i64)
    };
    pane.start_find();
    pane.update_search_term(r"\m^hit\nnext$");
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(4))
    );
    assert_eq!(active_line(&pane), 22);
    for expected in [11, 0, 33] {
        pane.search_up();
        assert_eq!(active_line(&pane), expected);
    }
    pane.search_down();
    assert_eq!(active_line(&pane), 0);
    pane.update_search_term("!");
    assert_eq!(pane.grid.find_viewport_end(), origin);
    assert!(pane.grid.search_results.active.is_none());
    pane.search_up();
    pane.search_down();
    assert_eq!(pane.grid.find_viewport_end(), origin);
    pane.update_search_term("\u{7f}");
    assert_eq!(active_line(&pane), 22);
}

#[test]
fn multiline_find_reprojects_cached_matches_when_wrapped_rows_scroll() {
    let content = "filler\r\n界lineABCDEFGHIJ\r\n\r\nnext line\r\n".repeat(8);
    let mut pane = create_pane_with_content(&content, 7);
    pane.start_find();
    pane.update_search_term(r"\m界line.*?next");
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(8))
    );

    // A fresh scan gives the reference projection after scrolling in either direction.
    for up in [true, false] {
        for _ in 0..15 {
            if up {
                pane.grid.scroll_up_one_line();
            } else {
                pane.grid.scroll_down_one_line();
            }
            let cached = found_ranges(&pane);
            pane.grid.search_viewport();
            assert_eq!(cached, found_ranges(&pane));
            assert_eq!(
                pane.grid.search_results.status(),
                Some(SearchStatus::MatchCount(8))
            );
        }
    }
}

#[test]
fn multiline_find_refreshes_after_live_output_and_resize() {
    let mut pane = create_pane_with_content("first\r\nlast", 40);
    pane.start_find();
    pane.update_search_term(r"\mfirst\nlast");
    assert_eq!(found_ranges(&pane), vec![((0, 0), (1, 4))]);

    pane.grid.scroll_down_one_line(); // Return to live output.
    pane.handle_pty_bytes(b"\r\nfirst\r\nlast".to_vec());
    pane.grid.ensure_multiline_find();
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(2))
    );
    assert_eq!(
        found_ranges(&pane),
        vec![((0, 0), (1, 4)), ((2, 0), (3, 4))]
    );

    pane.grid.change_size(10, 4);
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(2))
    );
    assert_eq!(
        found_ranges(&pane),
        vec![((0, 0), (2, 4)), ((3, 0), (5, 4))]
    );
}

#[test]
fn find_regex_sees_the_complete_line_at_both_viewport_edges() {
    let line = format!("prefix{}suffix", "7".repeat(60));
    let mut pane = create_pane_with_content(&line, 5);
    pane.grid.scroll_up_one_line();
    pane.grid.scroll_up_one_line();
    pane.start_find();
    pane.update_search_term(r"^prefix7+suffix$");
    let matches = found_ranges(&pane);
    assert_eq!(matches.len(), 1);
    let ((start, _), (end, _)) = matches[0];
    assert!(start < 0 && end >= pane.grid.viewport.len() as isize);
    pane.search_up();
    assert!(pane.grid.search_results.active.is_some());
}

#[test]
fn find_edits_restart_at_the_original_scrolled_viewport_and_cycle_backward() {
    let content: String = (0..34)
        .map(|i| {
            if i % 10 == 0 {
                format!("hit {i:02}\r\n")
            } else {
                "filler\r\n".to_owned()
            }
        })
        .collect();
    let mut pane = create_pane_with_content(&content, 40);
    for _ in 0..10 {
        pane.grid.scroll_up_one_line();
    }
    let origin = pane.grid.find_viewport_end();
    pane.start_find();
    pane.update_search_term(r"^hit [0-9]+");
    let active_line = |pane: &TerminalPane| {
        let selection = pane.grid.search_results.active.unwrap();
        let start = pane.grid.find_viewport_end() - pane.grid.viewport.len() as u64;
        start.saturating_add_signed(selection.start.line() as i64)
    };
    assert_eq!(active_line(&pane), 20);
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(4))
    );
    for expected in [10, 0, 30] {
        pane.search_up();
        assert_eq!(active_line(&pane), expected);
        assert_eq!(
            pane.grid.search_results.status(),
            Some(SearchStatus::MatchCount(4))
        );
    }
    pane.update_search_term("$");
    assert_eq!(pane.grid.find_viewport_end(), origin);
    assert_eq!(active_line(&pane), 20);
}

#[test]
fn find_origin_does_not_move_with_new_live_output() {
    let mut pane = create_pane_with_content("hit 1\r\n", 40);
    pane.start_find();
    let origin = pane.grid.find_viewport_end();
    let new_output = format!("{}hit 2\r\n", "filler\r\n".repeat(20));
    pane.handle_pty_bytes(new_output.into_bytes());
    assert!(pane.grid.find_viewport_end() > origin);
    pane.update_search_term(r"^hit [0-9]");
    assert!(pane.grid.search_results.active.is_some());
    assert!(pane.grid.dump_screen(false).contains("hit 1"));
    assert!(!pane.grid.dump_screen(false).contains("hit 2"));
}

#[test]
fn missing_find_pattern_keeps_the_viewport_and_disables_navigation() {
    let content = format!("needle\r\n{}", "filler\r\n".repeat(40));
    let mut pane = create_pane_with_content(&content, 40);
    pane.grid.scroll_up_one_line();
    let origin = pane.grid.find_viewport_end();
    pane.start_find();
    pane.update_search_term("needle");
    assert!(pane.grid.search_results.active.is_some());
    assert!(pane.grid.find_viewport_end() < origin);

    pane.update_search_term(" not there");
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(0))
    );
    assert!(found_ranges(&pane).is_empty());
    for _ in 0..3 {
        pane.search_up();
        pane.search_down();
        assert_eq!(pane.grid.find_viewport_end(), origin);
        assert_eq!(pane.grid.search_results.active, None);
    }

    for _ in 0.." not there".len() {
        pane.update_search_term("\u{7f}");
    }
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::MatchCount(1))
    );
    assert!(pane.grid.search_results.active.is_some());
    assert!(pane.grid.dump_screen(false).contains("needle"));
}

#[test]
fn incomplete_find_clears_highlights_and_look_remains_literal() {
    let mut pane = create_pane_with_content("a.b axb", 40);
    pane.start_find();
    pane.update_search_term("a.b");
    assert_eq!(
        found_ranges(&pane),
        vec![((0, 0), (0, 3)), ((0, 4), (0, 7))]
    );
    pane.search_up();
    pane.update_search_term("[");
    assert_eq!(
        pane.grid.search_results.status(),
        Some(SearchStatus::InvalidRegex)
    );
    assert!(found_ranges(&pane).is_empty());
    pane.search_up();
    assert_eq!(pane.grid.search_results.active, None);
    pane.update_search_term("]");
    assert!(found_ranges(&pane).is_empty());
    pane.set_search_term_from_position("a.b", &Position::new(0, 0), 1);
    assert_eq!(found_ranges(&pane), vec![((0, 0), (0, 3))]);
}

const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";

#[test]
pub fn searching_for_a_decomposed_accent_matches_the_whole_cluster() {
    let mut terminal_pane = create_pane_with_content("cafe\u{0301} au lait", 40);
    terminal_pane.update_search_term("e\u{0301}");
    assert_eq!(found_ranges(&terminal_pane), vec![((0, 3), (0, 4))]);
}

#[test]
pub fn searching_for_a_base_letter_does_not_match_inside_a_decomposed_cluster() {
    let mut terminal_pane = create_pane_with_content("cafe\u{0301} e", 40);
    terminal_pane.update_search_term("e");
    assert_eq!(found_ranges(&terminal_pane), vec![((0, 5), (0, 6))]);
}

#[test]
pub fn searching_for_a_family_emoji_in_default_mode_highlights_its_group() {
    let mut terminal_pane = create_pane_with_content(&format!("ab{}cd", FAMILY), 40);
    terminal_pane.update_search_term(FAMILY);
    assert_eq!(found_ranges(&terminal_pane), vec![((0, 2), (0, 8))]);
}

#[test]
pub fn searching_for_a_family_emoji_in_grapheme_mode_highlights_one_cell() {
    let mut terminal_pane = create_pane_with_content(&format!("\u{1b}[?2027hab{}cd", FAMILY), 40);
    terminal_pane.update_search_term(FAMILY);
    assert_eq!(found_ranges(&terminal_pane), vec![((0, 2), (0, 4))]);
}

#[test]
pub fn searching_for_part_of_a_family_emoji_does_not_match() {
    let mut terminal_pane = create_pane_with_content(&format!("ab{}cd", FAMILY), 40);
    terminal_pane.update_search_term("\u{1F469}");
    assert_eq!(found_ranges(&terminal_pane), vec![]);
}

#[test]
pub fn searching_non_ascii_text_does_not_panic_and_finds_it() {
    let mut terminal_pane = create_pane_with_content("grüße und grüße", 40);
    terminal_pane.update_search_term("grüße");
    assert_eq!(
        found_ranges(&terminal_pane),
        vec![((0, 0), (0, 5)), ((0, 10), (0, 15))]
    );
}

#[test]
pub fn a_match_after_wide_characters_highlights_screen_columns() {
    let mut terminal_pane = create_pane_with_content("你好 world", 40);
    terminal_pane.update_search_term("world");
    assert_eq!(found_ranges(&terminal_pane), vec![((0, 5), (0, 10))]);
    assert_snapshot!(format!("{:?}", terminal_pane.grid));
}

#[test]
pub fn a_non_ascii_match_across_a_wrapped_line_is_found() {
    let mut terminal_pane = create_pane_with_content("xxxxxxxgrüße", 10);
    terminal_pane.update_search_term("grüße");
    assert_eq!(found_ranges(&terminal_pane), vec![((0, 7), (1, 2))]);
}

#[test]
pub fn case_insensitive_search_folds_greek_cyrillic_and_turkish() {
    let mut terminal_pane = create_pane_with_content("ΣΟΦΙΑ МОСКВА \u{0130}stanbul", 60);
    terminal_pane.update_search_term("σοφια");
    terminal_pane.toggle_search_case_sensitivity();
    assert_eq!(found_ranges(&terminal_pane), vec![((0, 0), (0, 5))]);
    terminal_pane.update_search_term("\0");
    terminal_pane.update_search_term("москва");
    terminal_pane.toggle_search_case_sensitivity();
    assert_eq!(found_ranges(&terminal_pane), vec![((0, 6), (0, 12))]);
    terminal_pane.update_search_term("\0");
    terminal_pane.update_search_term("i\u{0307}stanbul");
    terminal_pane.toggle_search_case_sensitivity();
    assert_eq!(found_ranges(&terminal_pane), vec![((0, 13), (0, 21))]);
}

#[test]
pub fn whole_word_search_respects_non_ascii_neighbours() {
    let mut terminal_pane = create_pane_with_content("überall all állé all", 40);
    terminal_pane.update_search_term("all");
    terminal_pane.toggle_search_whole_words();
    assert_eq!(
        found_ranges(&terminal_pane),
        vec![((0, 8), (0, 11)), ((0, 17), (0, 20))]
    );
}
