#![cfg(unix)]

use insta::assert_snapshot;
use zellij_integration_tests::{
    claim_first_terminal_and_wait_for_prompt, keys, normalized, split_down_and_wait_for_prompt,
    start_zellij, FakePtyHandle, TestSession,
};

const LAST_LINE: &str = "line40";

fn fill_pane_past_viewport(zellij: &TestSession) -> FakePtyHandle {
    let terminal = claim_first_terminal_and_wait_for_prompt(zellij);
    write_scrollback(zellij, &terminal);
    terminal
}

fn write_scrollback(zellij: &TestSession, terminal: &FakePtyHandle) {
    for line in 1..=40 {
        terminal.output(format!("line{line:02}\r\n").as_bytes());
    }
    zellij.wait_until("pane filled past its viewport", |grid| {
        grid.contains(LAST_LINE)
    });
}

#[test]
fn page_scroll_up() {
    let mut zellij = start_zellij();
    fill_pane_past_viewport(&zellij);

    zellij.send_stdin(&keys::ctrl('s'));
    zellij.send_stdin(&keys::ctrl('b'));

    let grid_snapshot = zellij.wait_until("scrolled up by a page", |grid_snapshot| {
        grid_snapshot.contains("PgDn|PgUp")
            && !grid_snapshot.contains(LAST_LINE)
            && grid_snapshot.contains("SCROLL 19/")
    });
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}

#[test]
fn page_scroll_down() {
    let mut zellij = start_zellij();
    fill_pane_past_viewport(&zellij);

    zellij.send_stdin(&keys::ctrl('s'));
    zellij.send_stdin(&keys::ctrl('b'));
    zellij.wait_until("scrolled up by a page", |grid_snapshot| {
        grid_snapshot.contains("PgDn|PgUp") && !grid_snapshot.contains(LAST_LINE)
    });

    zellij.send_stdin(&keys::ctrl('f'));

    let grid_snapshot =
        zellij.wait_until("scrolled back down toward the bottom", |grid_snapshot| {
            grid_snapshot.contains("line39")
                && grid_snapshot.status_bar_appears()
                && !grid_snapshot.contains("[ SCROLL ")
        });
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}

#[test]
fn half_page_scroll_up() {
    let mut zellij = start_zellij();
    fill_pane_past_viewport(&zellij);

    zellij.send_stdin(&keys::ctrl('s'));
    zellij.send_stdin(&keys::key('u'));

    let grid_snapshot = zellij.wait_until("scrolled up by half a page", |grid_snapshot| {
        grid_snapshot.contains("PgDn|PgUp")
            && !grid_snapshot.contains(LAST_LINE)
            && grid_snapshot.contains("SCROLL 10/")
    });
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}

#[test]
fn half_page_scroll_down() {
    let mut zellij = start_zellij();
    fill_pane_past_viewport(&zellij);

    zellij.send_stdin(&keys::ctrl('s'));
    zellij.send_stdin(&keys::key('u'));
    zellij.wait_until("scrolled up by half a page", |grid_snapshot| {
        grid_snapshot.contains("PgDn|PgUp") && !grid_snapshot.contains(LAST_LINE)
    });

    zellij.send_stdin(&keys::key('d'));

    let grid_snapshot =
        zellij.wait_until("scrolled back down toward the bottom", |grid_snapshot| {
            grid_snapshot.contains("line39")
                && grid_snapshot.status_bar_appears()
                && !grid_snapshot.contains("[ SCROLL ")
        });
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}

#[test]
fn scroll_down_one_line() {
    let mut zellij = start_zellij();
    fill_pane_past_viewport(&zellij);

    zellij.send_stdin(&keys::ctrl('s'));
    zellij.send_stdin(&keys::key('k'));
    zellij.send_stdin(&keys::key('k'));
    zellij.wait_until("scrolled up two lines", |grid_snapshot| {
        grid_snapshot.contains("SCROLL 2/")
    });

    zellij.send_stdin(&keys::key('j'));

    let grid_snapshot = zellij.wait_until("scrolled back down one line", |grid_snapshot| {
        grid_snapshot.contains("SCROLL 1/") && grid_snapshot.contains("PgDn|PgUp")
    });
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}

#[test]
fn scroll_to_bottom() {
    let mut zellij = start_zellij();
    fill_pane_past_viewport(&zellij);

    zellij.send_stdin(&keys::ctrl('s'));
    zellij.send_stdin(&keys::ctrl('b'));
    zellij.wait_until("scrolled up by a page", |grid_snapshot| {
        grid_snapshot.contains("PgDn|PgUp") && !grid_snapshot.contains(LAST_LINE)
    });

    zellij.send_stdin(&keys::ctrl('c'));

    let grid_snapshot =
        zellij.wait_until("returned to the bottom in normal mode", |grid_snapshot| {
            grid_snapshot.status_bar_appears()
                && grid_snapshot.contains(LAST_LINE)
                && !grid_snapshot.contains("[ SCROLL ")
        });
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}

#[test]
fn page_keys_browse_scrollback_with_or_without_an_editable_find_prompt() {
    let mut zellij = start_zellij();
    let terminal = zellij.expect_pty_spawn();
    write_scrollback(&zellij, &terminal);
    let stdin_before_keys = terminal.stdin_bytes();

    for finding in [false, true] {
        zellij.send_stdin(&keys::ctrl('s'));
        if finding {
            zellij.send_stdin(b"sline40");
            zellij.wait_until("Find opens with a query", |grid| {
                grid.contains("find: line40▏  1 match")
            });
        }
        zellij.send_stdin(&keys::PAGE_UP);
        zellij.wait_until("Page Up shows older output", |grid| {
            grid.contains("line01")
                && !grid.contains("line39")
                && (!finding || grid.contains("find: line40▏  1 match"))
        });
        zellij.send_stdin(&keys::PAGE_DOWN);
        zellij.wait_until("Page Down shows newer output", |grid| {
            grid.contains("line39")
                && !grid.contains("line01")
                && (!finding || grid.contains("find: line40▏  1 match"))
        });
    }
    assert_eq!(terminal.stdin_bytes(), stdin_before_keys);
    zellij.quit();
}

#[test]
fn one_escape_from_scroll_returns_to_live_output_without_reaching_the_shell() {
    let mut zellij = start_zellij();
    let terminal = zellij.expect_pty_spawn();
    write_scrollback(&zellij, &terminal);

    zellij.send_stdin(&keys::ctrl('s'));
    zellij.send_stdin(&keys::ctrl('b'));
    zellij.wait_until("scrolled up by a page", |grid| {
        grid.contains("line01") && !grid.contains(LAST_LINE)
    });
    let stdin_before_escape = terminal.stdin_bytes();

    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("one Escape returned to the live viewport", |grid| {
        grid.contains(LAST_LINE)
    });
    zellij.send_stdin(&keys::key('x'));
    let stdin = terminal.wait_for_stdin("normal typing is back in the shell", |bytes| {
        bytes.ends_with(b"x")
    });
    assert_eq!(&stdin[stdin_before_escape.len()..], b"x");

    zellij.quit();
}

#[test]
fn scroll_position_is_kept_when_leaving_scroll_mode() {
    let mut zellij = start_zellij();
    fill_pane_past_viewport(&zellij);

    zellij.send_stdin(&keys::ctrl('s'));
    for _ in 0..4 {
        zellij.send_stdin(&keys::key('k'));
    }
    zellij.wait_until("scrolled up four lines", |grid_snapshot| {
        grid_snapshot.contains("SCROLL 4/") && grid_snapshot.contains("PgDn|PgUp")
    });

    zellij.send_stdin(&keys::ctrl('s'));

    let grid_snapshot = zellij.wait_until(
        "normal mode restored with the viewport left where it was",
        |grid_snapshot| {
            grid_snapshot.status_bar_appears()
                && grid_snapshot.contains("SCROLL 4/")
                && !grid_snapshot.contains(LAST_LINE)
        },
    );
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}

#[test]
fn focusing_a_scrolled_pane_re_enters_scroll_mode_at_the_same_offset() {
    let mut zellij = start_zellij();
    let upper_terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    split_down_and_wait_for_prompt(&zellij);

    for line in 1..=40 {
        upper_terminal.output(format!("upper{:02}\r\n", line).as_bytes());
    }
    zellij.wait_until("upper pane filled past its viewport", |grid_snapshot| {
        grid_snapshot.contains("upper40")
    });

    zellij.send_stdin(&keys::alt('k'));
    zellij.send_stdin(&keys::ctrl('s'));
    for _ in 0..4 {
        zellij.send_stdin(&keys::key('k'));
    }
    zellij.wait_until("upper pane scrolled up four lines", |grid_snapshot| {
        grid_snapshot.contains("SCROLL: 4/") && grid_snapshot.contains("PgDn|PgUp")
    });

    zellij.send_stdin(&keys::ctrl('s'));
    zellij.wait_until("left scroll mode with the offset kept", |grid_snapshot| {
        grid_snapshot.status_bar_appears() && grid_snapshot.contains("SCROLL: 4/")
    });

    zellij.send_stdin(&keys::alt('j'));
    zellij.wait_until(
        "focusing the unscrolled pane returned the client to normal mode",
        |grid_snapshot| grid_snapshot.status_bar_appears() && !grid_snapshot.contains("PgDn|PgUp"),
    );

    zellij.send_stdin(&keys::alt('k'));

    let grid_snapshot = zellij.wait_until(
        "focusing the scrolled pane re-entered scroll mode at the same offset",
        |grid_snapshot| grid_snapshot.contains("PgDn|PgUp") && grid_snapshot.contains("SCROLL: 4/"),
    );
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}
