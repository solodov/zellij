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
        grid.contains("■ tab1") && grid.contains("■ Pane #1") && grid.contains("acme prompt")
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
fn full_frames_keep_the_stock_pane_layout() {
    let mut zellij = start_session("pane_frame_style \"full\"");
    zellij.expect_pty_spawn().output(b"stock prompt\r\n$ ");
    zellij.wait_until("full frame rendered without Acme tab controls", |grid| {
        grid.contains("┌") && grid.contains("stock prompt") && !grid.contains("■ tab1")
    });
    zellij.quit();
}

fn start_session(config: &str) -> TestSession {
    TestRunner::new(TERMINAL_SIZE)
        .with_config(config)
        .with_layout(LayoutInfo::Stringified("layout { pane; }".into()))
        .start()
}
