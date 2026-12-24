use super::{InitialContentsMode, TerminalPane};
use crate::panes::{kitty_graphics::KittyImageStore, sixel::SixelImageStore, LinkHandler};
use crate::tab::{AdjustedInput, Pane};
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use zellij_utils::{
    data::{BareKey, KeyWithModifier, Palette, Style},
    input::command::RunCommand,
    pane_size::PaneGeom,
};

#[test]
fn startup_choices_restore_history_only_for_the_shell_and_reset_terminal_modes() {
    for key in [BareKey::Enter, BareKey::Esc] {
        let mut pane = restored_pane();
        pane.handle_pty_bytes(b"\x1b[?1h\x1b[?1004h\x1b[?25l".to_vec());
        let action = press_key(&mut pane, key);
        match key {
            BareKey::Enter => assert!(matches!(
                action,
                Some(AdjustedInput::RunCommandInShellInThisPane(_))
            )),
            BareKey::Esc => assert!(matches!(
                action,
                Some(AdjustedInput::DropToShellInThisPane { .. })
            )),
            _ => unreachable!(),
        }
        assert!(!pane.grid.cursor_key_mode);
        assert!(!pane.grid.focus_event_tracking);
        assert!(pane.cursor_coordinates().unwrap().2);
        assert!(pane.initial_contents.is_none());
        assert!(pane.banner.is_none());
        assert!(!pane.is_held());
        if key == BareKey::Esc {
            assert_restored_history(&pane);
        } else {
            assert!(!pane.grid.dump_screen(true).contains("history"));
            assert_eq!(pane.grid.scrollback_position_and_length().1, 0);
        }

        pane.handle_pty_bytes(b"NEW OUTPUT\r\n".to_vec());
        assert_eq!(
            pane.grid.dump_screen(true).contains("history"),
            key == BareKey::Esc
        );
        assert!(pane.grid.dump_screen(false).contains("NEW OUTPUT"));
    }
}

#[test]
fn programmatic_rerun_starts_clean() {
    let mut pane = restored_pane();
    assert!(pane.rerun().is_some());
    assert!(!pane.grid.dump_screen(true).contains("history"));
    assert!(pane.initial_contents.is_none());
}

#[test]
fn banner_redraws_and_saves_do_not_overwrite_restored_contents() {
    let mut pane = restored_pane();
    let saved_contents = pane.serialize(true, Some(0)).unwrap();
    assert!(saved_contents.contains("history 00"));
    for columns in [60, 100, 80] {
        let mut geom = pane.geom;
        geom.cols.set_inner(columns);
        pane.set_geom(geom);
        pane.update_theme(Style::default().colors);
        assert!(pane.grid.dump_screen(false).contains("Waiting to run:"));
        assert_eq!(pane.serialize(true, Some(0)).unwrap(), saved_contents);
        assert!(!pane.grid.dump_screen(true).contains("history"));
    }
    press_key(&mut pane, BareKey::Esc);
    assert_restored_history(&pane);
}

#[test]
fn explicit_terminal_reset_after_startup_still_clears_history() {
    let mut pane = restored_pane();
    press_key(&mut pane, BareKey::Esc);
    assert_restored_history(&pane);
    pane.handle_pty_bytes(b"\x1bc".to_vec());
    assert!(!pane.grid.dump_screen(true).contains("history"));
    assert!(!pane.serialize(true, Some(0)).unwrap().contains("history"));
}

#[test]
fn panes_without_saved_contents_keep_existing_startup_behavior() {
    for first_run in [false, true] {
        for key in [BareKey::Enter, BareKey::Esc] {
            let mut pane = new_pane();
            pane.handle_pty_bytes(b"PREVIOUS OUTPUT\r\n".to_vec());
            pane.hold(Some(0), first_run, RunCommand::default());
            assert!(press_key(&mut pane, key).is_some());
            assert!(!pane.grid.dump_screen(true).contains("PREVIOUS OUTPUT"));
            assert!(!pane.grid.dump_screen(true).contains("Waiting to run:"));
        }
    }
}

#[test]
fn ordinary_held_layout_contents_are_replayed_when_running_the_command() {
    let mut pane = new_pane();
    pane.restore_initial_contents("INITIAL OUTPUT", InitialContentsMode::ReplayOnStartup);
    pane.hold(None, true, RunCommand::default());
    assert!(press_key(&mut pane, BareKey::Enter).is_some());
    assert!(pane.grid.dump_screen(false).contains("INITIAL OUTPUT"));
}

#[test]
fn unheld_initial_contents_are_not_retained_for_later_replay() {
    let mut pane = new_pane();
    pane.restore_initial_contents("INITIAL OUTPUT", InitialContentsMode::ReplayImmediately);
    assert!(pane.grid.dump_screen(false).contains("INITIAL OUTPUT"));
    assert!(pane.initial_contents.is_none());
    pane.handle_pty_bytes(b"\x1bcLIVE OUTPUT".to_vec());
    let saved_contents = pane.serialize(true, Some(0)).unwrap();
    assert!(saved_contents.contains("LIVE OUTPUT"));
    assert!(!saved_contents.contains("INITIAL OUTPUT"));
}

#[test]
fn dropping_to_shell_restores_osc133_history_with_one_fresh_prompt() {
    let mut source = new_pane();
    source.handle_pty_bytes(
        b"\x1b]133;A\x07old$ \x1b]133;B\x07echo hi\x1b]133;C\x07\r\noutput\x1b]133;D;0\x07\r\n\x1b]133;A\x07prompt$ \x1b]133;B\x07".to_vec(),
    );
    let saved_contents = source.serialize(true, Some(0)).unwrap();
    assert!(source.grid.dump_screen(true).contains("prompt$"));

    let mut pane = new_pane();
    pane.restore_initial_contents(&saved_contents, InitialContentsMode::ReplayOnShell);
    pane.hold(None, true, RunCommand::default());
    assert!(press_key(&mut pane, BareKey::Esc).is_some());
    pane.handle_pty_bytes(b"prompt$ ".to_vec());
    let contents = pane.grid.dump_screen(true);
    assert!(contents.contains("old$ echo hi"));
    assert!(contents.contains("output"));
    assert_eq!(contents.matches("prompt$").count(), 1);
}

#[test]
fn saved_titles_survive_startup_choices_and_remain_dynamic() {
    for serialize_viewport in [false, true] {
        for key in [BareKey::Enter, BareKey::Esc] {
            let mut source = new_pane();
            source.handle_pty_bytes(b"PRIVATE OUTPUT\r\n".to_vec());
            source.handle_pty_bytes(
                "\x1b]2;project 日本; feature-branch\x1b\\"
                    .as_bytes()
                    .to_vec(),
            );
            let saved_contents = source.serialize(serialize_viewport, Some(0)).unwrap();
            assert_eq!(
                saved_contents.contains("PRIVATE OUTPUT"),
                serialize_viewport
            );

            let mut pane = new_pane();
            pane.set_title("runner --resume".to_owned());
            pane.restore_initial_contents(&saved_contents, InitialContentsMode::ReplayOnShell);
            pane.hold(None, true, RunCommand::default());
            assert_eq!(pane.current_title(), "project 日本; feature-branch");
            assert_eq!(pane.custom_title(), None);
            assert_eq!(pane.stack_list_entry_label(), pane.current_title());
            assert!(pane.grid.dump_screen(false).contains("Waiting to run:"));
            assert!(!pane.grid.dump_screen(false).contains("PRIVATE OUTPUT"));

            let mut geom = pane.geom;
            geom.cols.set_inner(100);
            pane.set_geom(geom);
            pane.update_theme(Style::default().colors);
            assert_eq!(pane.current_title(), "project 日本; feature-branch");
            assert_eq!(
                pane.serialize(serialize_viewport, Some(0)).unwrap(),
                saved_contents
            );

            assert!(press_key(&mut pane, key).is_some());
            assert_eq!(pane.current_title(), "project 日本; feature-branch");
            let replayed = serialize_viewport && key == BareKey::Esc;
            assert_eq!(
                pane.grid.dump_screen(true).contains("PRIVATE OUTPUT"),
                replayed
            );
            if !replayed {
                assert_eq!(pane.cursor_coordinates().unwrap().0, 0);
                assert_eq!(pane.cursor_coordinates().unwrap().1, 0);
            }
            pane.handle_pty_bytes(b"\x1b]0;new live title\x07".to_vec());
            assert_eq!(pane.current_title(), "new live title");
        }
    }
}

#[test]
fn saved_titles_preserve_fallbacks_and_do_not_override_explicit_names() {
    let mut source = new_pane();
    source.set_title("previous command".to_owned());
    let fallback_contents = source.serialize(false, None).unwrap();
    let mut pane = new_pane();
    pane.set_title("restored command".to_owned());
    pane.restore_initial_contents(&fallback_contents, InitialContentsMode::ReplayImmediately);
    assert_eq!(pane.current_title(), "previous command");

    source.handle_pty_bytes(b"\x1b]2;application title\x07".to_vec());
    source.rename(b"explicit name".to_vec());
    let saved_contents = source.serialize(false, None).unwrap();
    pane.rename(source.custom_title().unwrap().into_bytes());
    pane.restore_initial_contents(&saved_contents, InitialContentsMode::ReplayOnShell);
    pane.hold(None, true, RunCommand::default());
    assert_eq!(pane.current_title(), "explicit name");
    pane.handle_pty_bytes(b"\x1b]2;new application title\x07".to_vec());
    assert_eq!(pane.current_title(), "explicit name");
    pane.rename(vec![]);
    assert_eq!(pane.current_title(), "new application title");
}

#[test]
fn saved_titles_cannot_inject_terminal_instructions() {
    let mut source = new_pane();
    source.grid.title = Some("project\x1b\x07\n\r\u{009c}name".to_owned());
    let saved_contents = source.serialize(false, None).unwrap();
    assert_eq!(saved_contents, "\x1b]2;projectname\x1b\\");
    let mut pane = new_pane();
    pane.restore_initial_contents(&saved_contents, InitialContentsMode::ReplayImmediately);
    assert_eq!(pane.current_title(), "projectname");
    assert_eq!(pane.cursor_coordinates().unwrap().1, 0);
}

fn press_key(pane: &mut TerminalPane, key: BareKey) -> Option<AdjustedInput> {
    pane.adjust_input_to_terminal(&Some(KeyWithModifier::new(key)), vec![], false, Some(1))
}

fn assert_restored_history(pane: &TerminalPane) {
    let contents = pane.grid.dump_screen(true);
    for line in 0..40 {
        let marker = format!("history {line:02}");
        assert_eq!(contents.matches(&marker).count(), 1, "{marker}: {contents}");
    }
    assert!(!contents.contains("Waiting to run:"));
    assert!(!contents.contains("drop to shell"));
    assert!(pane.grid.scrollback_position_and_length().1 > 0);
}

fn restored_pane() -> TerminalPane {
    let mut source = new_pane();
    for line in 0..40 {
        source.handle_pty_bytes(format!("\x1b[31mhistory {line:02}\x1b[0m\r\n").into_bytes());
    }
    let contents = source.serialize(true, Some(0)).unwrap();
    let mut pane = new_pane();
    pane.restore_initial_contents(&contents, InitialContentsMode::ReplayOnShell);
    pane.hold(None, true, RunCommand::default());
    pane
}

fn new_pane() -> TerminalPane {
    let mut geom = PaneGeom::default();
    geom.cols.set_inner(80);
    geom.rows.set_inner(10);
    TerminalPane::new(
        1,
        geom,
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
    )
}
