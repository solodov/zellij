#![cfg(unix)]

use zellij_integration_tests::{keys, start_zellij, AnsiCode};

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
