#![cfg(unix)]

use zellij_integration_tests::{
    keys, start_zellij, AnsiCode, GridSnapshot, LayoutInfo, TestRunner, TERMINAL_SIZE,
};

#[test]
fn multiline_dot_highlights_the_entire_match_without_an_inline_flag() {
    let mut zellij = start_zellij();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(b"first\r\n\r\nsecond");
    zellij.wait_until("both output lines are visible", |grid| {
        grid.contains("first") && grid.contains("second")
    });

    zellij.send_stdin(&keys::ctrl('s'));
    zellij.send_stdin(br"s\mfirst.*?second");
    let grid = zellij.wait_until("Find reports a multiline match", |grid| {
        grid.contains(r"find: \mfirst.*?second▏  1 match")
    });
    let active_match = Some(AnsiCode::RgbCode((0x91, 0x61, 0xc9)));
    assert_eq!(grid.cell_style(0, 2).background, active_match);
    assert_eq!(grid.cell_style(0, 3).background, active_match);
    assert_eq!(grid.cell_style(5, 4).background, active_match);
    assert_ne!(grid.cell_style(6, 4).background, active_match);
    zellij.quit();
}

#[test]
fn extending_a_multiline_query_keeps_the_latest_line_match() {
    let mut zellij = start_zellij();
    let terminal = zellij.expect_pty_spawn();
    let output = format!(
        "package old\r\n{}package latest\r\nprompt",
        "building\r\n".repeat(40)
    );
    terminal.output(output.as_bytes());
    let initial = zellij.wait_until("the latest package is visible", |grid| {
        grid.contains("package latest") && grid.contains("prompt")
    });
    let latest_row = initial.row_of_line("package latest").unwrap();
    let prompt_row = initial.row_of_line("prompt").unwrap();

    zellij.send_stdin(&keys::ctrl('s'));
    zellij.send_stdin(br"s\mpackage");
    let prefix = zellij.wait_until("the literal prefix has two matches", |grid| {
        grid.contains(r"find: \mpackage▏  2 matches")
    });
    let active_match = Some(AnsiCode::RgbCode((0x91, 0x61, 0xc9)));
    assert_eq!(prefix.cell_style(0, latest_row).background, active_match);
    assert_ne!(prefix.cell_style(7, latest_row).background, active_match);

    zellij.send_stdin(b".+");
    let extended = zellij.wait_until("greedy dot keeps both line matches", |grid| {
        grid.contains(r"find: \mpackage.+▏  2 matches")
    });
    assert_eq!(extended.row_of_line("package latest"), Some(latest_row));
    assert_eq!(extended.cell_style(13, latest_row).background, active_match);
    assert_ne!(extended.cell_style(0, prompt_row).background, active_match);

    zellij.send_stdin(&keys::ENTER);
    let older = zellij.wait_until("Enter jumps to the older package", |grid| {
        grid.contains("package old")
    });
    assert_eq!(
        older
            .cell_style(10, older.row_of_line("package old").unwrap())
            .background,
        active_match
    );
    zellij.quit();
}

#[test]
fn unfocused_find_and_look_titles_keep_their_query_and_styling() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_layout(LayoutInfo::Stringified(
            r#"layout { pane split_direction="vertical" { pane name="backend" focus=true; pane name="shell"; }; }"#.to_owned(),
        ))
        .start();
    let backend = zellij.expect_pty_spawn();
    let shell = zellij.expect_pty_spawn();
    backend.output(b"needles");
    shell.output(b"idle");
    zellij.wait_until("both panes are ready", |grid| {
        grid.contains("■ backend") && grid.contains("□ shell") && grid.contains("needles")
    });

    zellij.send_stdin(&keys::ctrl('s'));
    zellij.send_stdin(b"sneedle");
    let focused = zellij.wait_until("Find shows a match in the focused pane", |grid| {
        grid.contains("■ find: needle▏  1 match")
    });
    zellij.send_stdin(b"\x1b[<0;90;10M\x1b[<0;90;10m"); // Click inside the right pane.
    let unfocused = zellij.wait_until("the search title stays when focus moves right", |grid| {
        grid.contains("□ find: needle▏  1 match") && grid.contains("■ shell")
    });

    assert_only_title_square_changes(&focused, &unfocused);

    zellij.send_stdin(b"x");
    shell.wait_for_stdin("typing goes to the newly focused pane", |bytes| {
        bytes.ends_with(b"x")
    });
    zellij.send_stdin(&keys::alt('h'));
    zellij.wait_until("Find becomes editable again on refocus", |grid| {
        grid.contains("■ find: needle▏  1 match")
    });
    zellij.send_stdin(b"s");
    zellij.wait_until("the existing query accepts input", |grid| {
        grid.contains("■ find: needles▏  1 match")
    });
    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("Find was canceled", |grid| grid.contains("■ backend"));

    zellij.send_stdin(b"\x1b[<2;2;3M"); // Open the Acme menu over the word "needles".
    zellij.wait_until("the Acme menu is open", |grid| grid.contains(" look "));
    zellij.send_stdin(b"\x1b[<2;4;6m"); // Release on Look, the third menu item.
    let focused = zellij.wait_until("Look shows its literal query", |grid| {
        grid.contains("■ look: needles")
    });
    zellij.send_stdin(&keys::alt('l'));
    let unfocused = zellij.wait_until("Look keeps its title after focus moves", |grid| {
        grid.contains("□ look: needles") && grid.contains("■ shell")
    });
    assert_only_title_square_changes(&focused, &unfocused);
    zellij.quit();
}

fn assert_only_title_square_changes(focused: &GridSnapshot, unfocused: &GridSnapshot) {
    let focused_title = &focused.styled_cells[1];
    let unfocused_title = &unfocused.styled_cells[1];
    let wrap_cell = focused_title
        .iter()
        .position(|cell| cell.text == "↩")
        .unwrap();
    let mut expected = focused_title[..=wrap_cell].to_vec();
    expected[1].text = "□".to_owned();
    assert_eq!(unfocused_title[..=wrap_cell], expected);
}
