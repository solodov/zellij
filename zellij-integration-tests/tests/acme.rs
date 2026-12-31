#![cfg(unix)]

use zellij_integration_tests::{keys, LayoutInfo, TestRunner, TestSession, TERMINAL_SIZE};
use zellij_utils::consts::session_layout_cache_file_name;

#[test]
fn acme_titles_and_explicit_pane_close_work_in_a_live_session() {
    let mut zellij = start_session(
        "pane_frame_style \"titles\"\nsession_serialization true\ndisable_session_metadata false",
    );
    zellij.expect_pty_spawn().output(b"acme prompt\r\n$ ");
    zellij.wait_until("Acme tab and pane titles rendered", |grid| {
        grid.contains("■ 1 tab1") && grid.contains("■ Pane #1") && grid.contains("acme prompt")
    });

    zellij.save_session();
    zellij.wait_for_serialized_session();
    let layout = session_layout_cache_file_name(&zellij.session_id());
    assert!(layout.exists());

    zellij.send_stdin(&keys::ctrl('p'));
    zellij.send_stdin(&keys::key('x'));
    zellij.wait_for_exit();
    assert!(
        !layout.exists(),
        "closing the last pane should forget its layout"
    );
}

#[test]
fn acme_tab_numbers_match_the_super_shortcuts() {
    let mut zellij = start_session("pane_frame_style \"titles\"");
    zellij.expect_pty_spawn().output(b"first tab");
    zellij.wait_until("the first tab is ready", |grid| {
        grid.contains("■ 1 tab1") && grid.contains("first tab")
    });

    zellij.send_stdin(&keys::ctrl('t'));
    zellij.send_stdin(&keys::key('n'));
    zellij.expect_pty_spawn().output(b"second tab");
    zellij.wait_until("both numbered tabs are visible", |grid| {
        grid.contains("□ 1 tab1") && grid.contains("■ 2 tab2") && grid.contains("second tab")
    });

    zellij.send_stdin(b"\x1b[49;9u"); // Kitty encoding of Super+1.
    zellij.wait_until("Super+1 activated the tab labeled 1", |grid| {
        grid.contains("■ 1 tab1") && grid.contains("□ 2 tab2") && grid.contains("first tab")
    });
    zellij.quit();
}

#[test]
fn acme_tab_labels_prefer_configured_super_keys_over_numbers() {
    let mut zellij = start_session(
        r#"pane_frame_style "titles"
keybinds {
    normal {
        bind "Super n" { GoToTab 1; }
        bind "Super ;" { GoToTab 2; }
    }
}
"#,
    );
    zellij.expect_pty_spawn().output(b"first tab");
    zellij.wait_until("the first tab shows its configured key", |grid| {
        grid.contains("■ n tab1") && grid.contains("first tab")
    });

    zellij.send_stdin(&keys::ctrl('t'));
    zellij.send_stdin(&keys::key('n'));
    zellij.expect_pty_spawn().output(b"second tab");
    zellij.wait_until("the second tab shows its punctuation key", |grid| {
        grid.contains("□ n tab1") && grid.contains("■ ; tab2")
    });

    zellij.send_stdin(b"\x1b[110;9u"); // Super+n, as forwarded by Alacritty.
    zellij.wait_until("Super+n activated the tab labeled n", |grid| {
        grid.contains("■ n tab1") && grid.contains("first tab")
    });
    zellij.send_stdin(b"\x1b[59;9u"); // Super+;
    zellij.wait_until("Super+; activated the tab labeled ;", |grid| {
        grid.contains("■ ; tab2") && grid.contains("second tab")
    });
    zellij.send_stdin(b"\x1b[49;9u"); // The original number binding remains an alias.
    zellij.wait_until("Super+1 activated the tab labeled n", |grid| {
        grid.contains("■ n tab1") && grid.contains("first tab")
    });
    zellij.quit();
}

#[test]
fn full_frames_keep_the_stock_pane_layout() {
    let mut zellij = start_session("pane_frame_style \"full\"");
    zellij.expect_pty_spawn().output(b"stock prompt\r\n$ ");
    zellij.wait_until("full frame rendered without Acme tab controls", |grid| {
        grid.contains("┌") && grid.contains("stock prompt") && !grid.contains("■ 1 tab1")
    });
    zellij.quit();
}

fn start_session(config: &str) -> TestSession {
    TestRunner::new(TERMINAL_SIZE)
        .with_config(config)
        .with_layout(LayoutInfo::Stringified("layout { pane; }".into()))
        .start()
}
