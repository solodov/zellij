#![cfg(unix)]

use std::{collections::HashMap, path::Path};

use insta::assert_snapshot;
use zellij_integration_tests::{
    keys, normalized, LayoutInfo, TestRunner, TestSession, PROMPT, TERMINAL_SIZE,
};
use zellij_utils::{cli::CliAction, input::command::TerminalAction};

const RESURRECT_LAYOUT: &str = r#"
layout {
    default_tab_template {
        pane size=1 borderless=true {
            plugin location="tab-bar"
        }
        children
        pane size=1 borderless=true {
            plugin location="status-bar"
        }
    }
    tab name="alpha" {
        pane
    }
    tab name="beta" focus=true {
        pane
    }
}
"#;

fn start_serializing_session(extra_config: &str) -> TestSession {
    TestRunner::new(TERMINAL_SIZE)
        .with_config(&format!("session_serialization true\n{}", extra_config))
        .with_layout(LayoutInfo::Stringified(RESURRECT_LAYOUT.to_string()))
        .start()
}

fn wait_for_layout_loaded(zellij: &TestSession) {
    zellij.wait_until("layout loaded with both tabs", |grid_snapshot| {
        grid_snapshot.contains("alpha")
            && grid_snapshot.contains("beta")
            && grid_snapshot.status_bar_appears()
    });
}

#[test]
fn quit_and_resurrect_session() {
    let mut zellij = start_serializing_session("");
    wait_for_layout_loaded(&zellij);

    zellij.send_stdin(&keys::ctrl('p'));
    zellij.send_stdin(&keys::key('r'));
    let new_pane = zellij.expect_pty_spawn();
    new_pane.output(PROMPT);
    zellij.wait_until("new pane opened before serialization", |grid_snapshot| {
        grid_snapshot.contains("│")
    });

    zellij.save_session();
    zellij.wait_for_serialized_session();
    zellij.quit();

    zellij.resurrect(TERMINAL_SIZE);
    let grid_snapshot = zellij.wait_until(
        "resurrected session restored the runtime pane",
        |grid_snapshot| {
            grid_snapshot.contains("Zellij (test")
                && grid_snapshot.contains("alpha")
                && grid_snapshot.contains("beta")
                && grid_snapshot.contains("│")
                && grid_snapshot.status_bar_appears()
        },
    );
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}

#[test]
fn quitting_session_saves_final_resurrection_state_without_waiting_for_interval() {
    let mut zellij = start_serializing_session("serialization_interval 1000");
    wait_for_layout_loaded(&zellij);

    zellij.send_stdin(&keys::ctrl('p'));
    zellij.send_stdin(&keys::key('r'));
    let new_pane = zellij.expect_pty_spawn();
    new_pane.output(PROMPT);
    zellij.wait_until("new pane opened before final save", |grid_snapshot| {
        grid_snapshot.contains("│")
    });

    zellij.quit();
    zellij.resurrect(TERMINAL_SIZE);
    zellij.wait_until(
        "resurrected session restored the pane from the final save",
        |grid_snapshot| grid_snapshot.contains("│") && grid_snapshot.status_bar_appears(),
    );
    zellij.quit();
}

#[test]
fn running_a_saved_command_starts_clean_and_marks_the_shell_spawn() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_config("session_serialization true\nserialize_pane_viewport true\ndisable_session_metadata false")
        .with_layout(LayoutInfo::Stringified(
            r#"layout { pane command="restored-command"; }"#.to_owned(),
        ))
        .start();
    let original = zellij.expect_pty_spawn();
    assert_eq!(original.env_var("ZELLIJ_PANE_RESURRECTED"), None);
    original.output(b"COMMAND_STARTED\r\n");
    zellij.wait_until("the original command started", |grid| {
        grid.contains("COMMAND_STARTED")
    });
    zellij.save_session();
    zellij.wait_for_serialized_session();
    zellij.quit();

    zellij.resurrect(TERMINAL_SIZE);
    let restored = zellij.expect_pty_spawn();
    zellij.wait_until("the restored command is waiting to run", |grid| {
        grid.contains("Waiting to run: restored-command")
    });
    assert!(restored.terminal_action().is_none());

    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("the restored shell started", |grid| {
        restored.terminal_action().is_some() && !grid.contains("Waiting to run:")
    });
    assert_eq!(
        restored.env_var("ZELLIJ_PANE_RESURRECTED").as_deref(),
        Some("1")
    );
    restored.output(PROMPT);
    restored.wait_for_stdin("the saved command was sent to the shell", |stdin| {
        stdin.ends_with(b"restored-command\n")
    });
    restored.output(b"FRESH_COMMAND_OUTPUT\r\n");
    zellij.wait_until("fresh output after running the command", |grid| {
        grid.contains("FRESH_COMMAND_OUTPUT")
    });
    assert!(!String::from_utf8_lossy(&zellij.raw_bytes()).contains("COMMAND_STARTED"));

    zellij.send_stdin(&keys::ctrl('p'));
    zellij.send_stdin(&keys::key('n'));
    let new_pane = zellij.expect_pty_spawn();
    assert_eq!(new_pane.env_var("ZELLIJ_PANE_RESURRECTED"), None);
    zellij.quit();
}

#[test]
fn force_run_starts_commands_in_a_shell_without_replaying_their_history() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_config("session_serialization true\nserialize_pane_viewport true\ndisable_session_metadata false\ndefault_shell \"/configured-shell\"")
        .with_layout(LayoutInfo::Stringified(
            r#"layout { pane; pane command="restored-command" cwd="/restore-workspace" { args "two words"; }; }"#.to_owned(),
        ))
        .start();
    let is_saved_command = |action| match action {
        Some(TerminalAction::RunCommand(command)) => {
            command.command.as_os_str() == "restored-command"
        },
        _ => false,
    };
    for _ in 0..2 {
        let pane = zellij.expect_pty_spawn();
        assert_eq!(pane.env_var("ZELLIJ_PANE_RESURRECTED"), None);
        if is_saved_command(pane.terminal_action()) {
            pane.output(b"PREVIOUS_APP_OUTPUT\r\n\x1b]2;app workspace\x07");
        } else {
            pane.output(b"SAVED_SHELL_HISTORY\r\n");
        }
    }
    zellij.wait_until("both panes drew output before shutdown", |grid| {
        grid.contains("SAVED_SHELL_HISTORY") && grid.contains("PREVIOUS_APP_OUTPUT")
    });
    zellij.save_session();
    zellij.wait_for_serialized_session();
    zellij.quit();

    zellij.resurrect_with_commands(TERMINAL_SIZE);
    let panes = [zellij.expect_pty_spawn(), zellij.expect_pty_spawn()];
    let command = panes
        .iter()
        .find(|pane| pane.env_var("ZELLIJ_PANE_RESURRECTED").as_deref() == Some("1"))
        .expect("the saved command should be started without waiting for Enter");
    for pane in &panes {
        let expected = (pane.terminal_id() == command.terminal_id()).then_some("1");
        assert_eq!(pane.env_var("ZELLIJ_PANE_RESURRECTED").as_deref(), expected);
    }
    if cfg!(unix) {
        assert!(matches!(
            command.terminal_action(),
            Some(TerminalAction::RunCommand(shell))
                if shell.command == Path::new("/configured-shell")
                    && shell.cwd.as_deref() == Some(Path::new("/restore-workspace"))
                    && !shell.hold_on_close
        ));
        command.output(PROMPT);
        command.wait_for_stdin("the shell starts the saved command without Enter", |stdin| {
            stdin.ends_with(b"restored-command 'two words'\n")
        });
    } else {
        assert!(is_saved_command(command.terminal_action()));
    }
    command.output(b"FRESH_APP_OUTPUT\r\n");
    zellij.wait_until("only the shell replays saved output", |grid| {
        grid.contains("FRESH_APP_OUTPUT")
            && grid.contains("SAVED_SHELL_HISTORY")
            && grid.contains("app workspace")
    });
    assert!(!String::from_utf8_lossy(&zellij.raw_bytes()).contains("PREVIOUS_APP_OUTPUT"));
    zellij.quit();
}

#[test]
fn terminal_ids_survive_resurrection_without_reusing_closed_ids() {
    let layout = r#"
        layout {
            tab name="work" focus=true hide_floating_panes=true {
                pane command="discarded-command"
                pane command="restored-command" focus=true
                floating_panes {
                    pane command="floating-command"
                }
            }
            tab name="other" {
                pane command="other-command"
            }
        }
    "#;
    let command_name = |action| match action {
        Some(TerminalAction::RunCommand(cmd)) => Some(cmd.command),
        _ => None,
    };
    for force_run in [false, true] {
        let mut zellij = TestRunner::new(TERMINAL_SIZE)
            .with_config("session_serialization true\ndisable_session_metadata false")
            .with_layout(LayoutInfo::Stringified(layout.to_owned()))
            .start();
        let mut saved_ids = HashMap::new();
        for _ in 0..4 {
            let pane = zellij.expect_pty_spawn();
            let command = command_name(pane.terminal_action()).unwrap();
            if command.as_os_str() == "restored-command" {
                pane.output(b"READY_TO_SAVE\r\n");
            }
            saved_ids.insert(command, pane.terminal_id());
        }
        zellij.wait_until("the original pane is ready", |grid| {
            grid.contains("READY_TO_SAVE")
        });
        let discarded = saved_ids.remove(Path::new("discarded-command")).unwrap();
        assert_eq!(
            zellij.run_cli_action(CliAction::ClosePane {
                pane_id: Some(format!("terminal_{discarded}")),
            }),
            0
        );

        // Leave one gap between saved IDs and another beyond their maximum. The first
        // catches renumbering, and the second catches restoring only max(saved ID) + 1.
        zellij.send_stdin(&keys::ctrl('p'));
        zellij.send_stdin(&keys::key('n'));
        let last = zellij.expect_pty_spawn();
        last.output(b"TEMPORARY_PANE\r\n");
        zellij.wait_until("the temporary pane is ready", |grid| {
            grid.contains("TEMPORARY_PANE")
        });
        assert_eq!(
            zellij.run_cli_action(CliAction::ClosePane {
                pane_id: Some(format!("terminal_{}", last.terminal_id())),
            }),
            0
        );
        zellij.save_session();
        zellij.wait_for_serialized_session();
        zellij.quit();

        if force_run {
            zellij.resurrect_with_commands(TERMINAL_SIZE);
        } else {
            zellij.resurrect(TERMINAL_SIZE);
        }
        let restored = [
            zellij.expect_pty_spawn(),
            zellij.expect_pty_spawn(),
            zellij.expect_pty_spawn(),
        ];
        let mut actual_ids: Vec<_> = restored.iter().map(|pane| pane.terminal_id()).collect();
        actual_ids.sort_unstable();
        let mut expected_ids: Vec<_> = saved_ids.values().copied().collect();
        expected_ids.sort_unstable();
        assert_eq!(actual_ids, expected_ids);
        let foreground = restored
            .iter()
            .find(|pane| pane.terminal_id() == saved_ids[Path::new("restored-command")])
            .unwrap();
        if force_run {
            for (command, id) in &saved_ids {
                let pane = restored.iter().find(|pane| pane.terminal_id() == *id).unwrap();
                assert_eq!(pane.env_var("ZELLIJ_PANE_RESURRECTED").as_deref(), Some("1"));
                if cfg!(unix) {
                    pane.output(PROMPT);
                    let expected_input = format!("{}\n", command.display());
                    pane.wait_for_stdin("the command reached its original pane", |stdin| {
                        stdin.ends_with(expected_input.as_bytes())
                    });
                } else {
                    assert_eq!(command_name(pane.terminal_action()).as_ref(), Some(command));
                }
            }
            foreground.output(b"FORCE_RUN_STARTED\r\n");
            zellij.wait_until("the restored command is running", |grid| {
                grid.contains("FORCE_RUN_STARTED")
            });
        } else {
            zellij.wait_until("the original focused pane is waiting", |grid| {
                grid.contains("Waiting to run: restored-command")
            });
            assert!(foreground.terminal_action().is_none());
            zellij.send_stdin(&keys::ENTER);
            zellij.wait_until("the saved terminal ID acquired a shell", |_| {
                foreground.terminal_action().is_some()
            });
            foreground.output(PROMPT);
            foreground.wait_for_stdin(
                "the saved command ran in the original terminal ID",
                |stdin| stdin.ends_with(b"restored-command\n"),
            );
        }

        zellij.send_stdin(&keys::ctrl('p'));
        zellij.send_stdin(&keys::key('n'));
        let fresh = zellij.expect_pty_spawn();
        assert_eq!(fresh.terminal_id(), last.terminal_id() + 1);
        zellij.quit();
    }
}

#[test]
fn normal_layouts_do_not_use_saved_terminal_ids() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_layout(LayoutInfo::Stringified(
            r#"layout next_terminal_id=51 { pane terminal_id=50 command="fresh-layout-command"; }"#
                .to_owned(),
        ))
        .start();
    let pane = zellij.expect_pty_spawn();
    assert_eq!(pane.terminal_id(), 0);
    assert!(
        matches!(pane.terminal_action(), Some(TerminalAction::RunCommand(command))
        if command.command.as_os_str() == "fresh-layout-command")
    );
    zellij.quit();
}

#[test]
fn dropping_to_shell_restores_floating_titles_with_or_without_saved_output() {
    let layout = r#"
        layout {
            pane
            floating_panes {
                pane command="floating-command"
            }
        }
    "#;
    for serialize_viewport in [false, true] {
        let mut zellij = TestRunner::new(TERMINAL_SIZE)
            .with_config(&format!(
                "session_serialization true\nserialization_interval 1000\nserialize_pane_viewport {serialize_viewport}\ndisable_session_metadata false"
            ))
            .with_layout(LayoutInfo::Stringified(layout.to_owned()))
            .start();
        for _ in 0..2 {
            let terminal = zellij.expect_pty_spawn();
            match terminal.terminal_action() {
                Some(TerminalAction::RunCommand(command))
                    if command
                        .command
                        .to_string_lossy()
                        .contains("floating-command") =>
                {
                    terminal.output(b"PRIVATE FLOATING OUTPUT\r\n\x1b]2;floating project\x07");
                },
                _ => terminal.output(PROMPT),
            }
        }
        zellij.wait_until("floating title rendered before shutdown", |grid| {
            grid.contains("floating project") && grid.contains("PRIVATE FLOATING OUTPUT")
        });
        zellij.save_session();
        zellij.wait_for_serialized_session();
        zellij.quit();

        zellij.resurrect(TERMINAL_SIZE);
        let terminals = [zellij.expect_pty_spawn(), zellij.expect_pty_spawn()];
        let floating = terminals
            .iter()
            .find(|terminal| terminal.terminal_action().is_none())
            .expect("restored command is held until startup choice");
        zellij.wait_until("saved floating title shown while waiting to run", |grid| {
            grid.contains("floating project")
                && grid.contains("Waiting to run: floating-command")
                && !grid.contains("PRIVATE FLOATING OUTPUT")
        });
        zellij.send_stdin(&keys::ESC);
        zellij.wait_until("floating pane dropped to shell", |grid| {
            floating.terminal_action().is_some()
                && !grid.contains("Waiting to run:")
                && grid.contains("PRIVATE FLOATING OUTPUT") == serialize_viewport
        });
        assert_eq!(
            floating.env_var("ZELLIJ_PANE_RESURRECTED").as_deref(),
            Some("1")
        );
        floating.output(b"\x1b]2;new floating title\x07");
        zellij.wait_until("live title replaced saved floating title", |grid| {
            grid.contains("new floating title") && !grid.contains("floating project")
        });
        zellij.quit();
    }
}

#[test]
fn closing_all_panes_forgets_resurrection_state() {
    let mut zellij = start_serializing_session("");
    wait_for_layout_loaded(&zellij);
    zellij.save_session();
    zellij.wait_for_serialized_session();

    let layout_path = zellij_utils::consts::session_layout_cache_file_name(zellij.session_name());
    assert!(
        layout_path.exists(),
        "expected saved resurrection layout at {}",
        layout_path.display()
    );

    zellij.send_stdin(&keys::ctrl('p'));
    zellij.send_stdin(&keys::key('x'));
    zellij.wait_until("first tab was closed", |grid_snapshot| {
        grid_snapshot.contains("alpha") && !grid_snapshot.contains("beta")
    });

    zellij.send_stdin(&keys::ctrl('p'));
    zellij.send_stdin(&keys::key('x'));
    zellij.wait_for_exit();

    assert!(
        !layout_path.exists(),
        "closing all panes should delete resurrection layout at {}",
        layout_path.display()
    );
}

#[test]
fn quit_and_resurrect_session_with_viewport_serialization() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_config("session_serialization true\nserialize_pane_viewport true")
        .start();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(b"VIEWPORT_CONTENT_TO_RESTORE\n");
    zellij.wait_until(
        "pane content rendered before serialization",
        |grid_snapshot| {
            grid_snapshot.contains("VIEWPORT_CONTENT_TO_RESTORE")
                && grid_snapshot.status_bar_appears()
        },
    );

    zellij.save_session();
    zellij.wait_for_serialized_session();
    zellij.quit();

    zellij.resurrect(TERMINAL_SIZE);
    let grid_snapshot =
        zellij.wait_until("resurrected viewport and chrome settled", |grid_snapshot| {
            grid_snapshot.contains("VIEWPORT_CONTENT_TO_RESTORE")
                && grid_snapshot.contains("Zellij (test")
                && grid_snapshot.tab_bar_appears()
                && grid_snapshot.status_bar_appears()
        });
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}

const PRE_BARS_PLUGIN_ALIASES: &str = r#"
plugins {
    tab-bar location="zellij:tab-bar"
    status-bar location="zellij:status-bar"
    compact-bar location="zellij:compact-bar"
}
"#;

fn assert_bars_stay_in_place_after_closing_a_resurrected_pane(config: &str, save_explicitly: bool) {
    let mut zellij = TestRunner::new(TERMINAL_SIZE).with_config(config).start();
    let first = zellij.expect_pty_spawn();
    first.output(PROMPT);
    for _ in 0..2 {
        zellij.send_stdin(&keys::ctrl('p'));
        zellij.send_stdin(&keys::key('n'));
        let pane = zellij.expect_pty_spawn();
        pane.output(PROMPT);
    }
    zellij.wait_until("three panes are open", |grid_snapshot| {
        grid_snapshot.status_bar_appears() && grid_snapshot.contains("Pane #3")
    });

    if save_explicitly {
        zellij.save_session();
    }
    zellij.wait_for_serialized_session();
    zellij.quit();

    zellij.resurrect(TERMINAL_SIZE);
    zellij.wait_until("the resurrected session is drawn", |grid_snapshot| {
        grid_snapshot.tab_bar_appears()
            && grid_snapshot.status_bar_appears()
            && grid_snapshot.contains("Pane #3")
    });
    zellij.send_stdin(&keys::ctrl('p'));
    zellij.send_stdin(&keys::key('h'));
    zellij.send_stdin(&keys::key('x'));

    let grid_snapshot = zellij.wait_until("the first pane is closed", |grid_snapshot| {
        grid_snapshot.text.matches("Pane #").count() < 3
    });
    assert_eq!(
        grid_snapshot.row_of_line("Tab #1"),
        Some(0),
        "tab bar is not on the first row:\n{}",
        grid_snapshot
    );
    assert_eq!(
        grid_snapshot.row_of_line("LOCK"),
        Some(TERMINAL_SIZE.rows - 1),
        "status bar is not on the last row:\n{}",
        grid_snapshot
    );
    zellij.quit();
}

#[test]
fn closing_a_pane_after_resurrection_keeps_the_bars_in_place() {
    assert_bars_stay_in_place_after_closing_a_resurrected_pane("session_serialization true", true);
}

#[test]
fn closing_a_pane_after_periodic_resurrection_keeps_the_bars_in_place() {
    assert_bars_stay_in_place_after_closing_a_resurrected_pane(
        "session_serialization true\nserialization_interval 1\ndisable_session_metadata false",
        false,
    );
}

#[test]
fn closing_a_pane_after_resurrection_with_pre_bars_aliases_keeps_the_bars_in_place() {
    assert_bars_stay_in_place_after_closing_a_resurrected_pane(
        &format!("session_serialization true\n{}", PRE_BARS_PLUGIN_ALIASES),
        true,
    );
}

#[test]
fn closing_a_pane_after_periodic_resurrection_with_pre_bars_aliases_keeps_the_bars_in_place() {
    assert_bars_stay_in_place_after_closing_a_resurrected_pane(
        &format!(
            "session_serialization true\nserialization_interval 1\ndisable_session_metadata false\n{}",
            PRE_BARS_PLUGIN_ALIASES
        ),
        false,
    );
}
