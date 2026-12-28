#![cfg(unix)]

use std::{collections::HashMap, path::Path};

use zellij_integration_tests::{keys, LayoutInfo, TestRunner, TestSession, PROMPT, TERMINAL_SIZE};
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
        .with_config(&format!(
            "session_serialization true\ndisable_session_metadata false\n{extra_config}"
        ))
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

/// Opens a new pane once both tabs are ready, and waits until it can be saved.
fn open_runtime_pane(zellij: &TestSession) {
    wait_for_layout_loaded(zellij);
    // TestRunner queues the initial panes as well as panes created later.
    for _ in 0..2 {
        zellij.expect_pty_spawn();
    }
    zellij.send_stdin(&keys::ctrl('p'));
    zellij.send_stdin(&keys::key('r'));
    let new_pane = zellij.expect_pty_spawn();
    new_pane.output(b"RUNTIME_PANE_READY\r\n");
    zellij.wait_until("the new pane is visible before saving", |grid| {
        grid.contains("RUNTIME_PANE_READY")
    });
}

/// Checks that the saved tab is active and contains both its original and runtime panes.
fn assert_runtime_pane_restored(zellij: &TestSession) {
    wait_for_layout_loaded(zellij);
    zellij.wait_until("the active tab restored both panes", |grid| {
        grid.contains("Pane #1") && grid.contains("Pane #2")
    });
}

#[test]
fn quit_and_resurrect_session() {
    let mut zellij = start_serializing_session("");
    open_runtime_pane(&zellij);
    zellij.save_session();
    zellij.wait_for_serialized_session();
    zellij.quit();

    zellij.resurrect(TERMINAL_SIZE);
    assert_runtime_pane_restored(&zellij);
    zellij.quit();
}

#[test]
fn quitting_session_saves_final_resurrection_state_without_waiting_for_interval() {
    let mut zellij = start_serializing_session("serialization_interval 1000");
    open_runtime_pane(&zellij);
    zellij.quit();

    zellij.resurrect(TERMINAL_SIZE);
    assert_runtime_pane_restored(&zellij);
    zellij.quit();
}

#[test]
fn running_a_saved_command_starts_clean_and_marks_only_the_command() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_config(
            "session_serialization true\nserialize_pane_viewport true\ndisable_session_metadata false\nenv {\n    ZELLIJ_PANE_RESURRECTED \"stale\"\n}",
        )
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
    assert_eq!(restored.env_var("ZELLIJ_PANE_RESURRECTED"), None);
    restored.output(PROMPT);
    restored.wait_for_stdin(
        "the saved command was sent to the shell with the marker",
        |stdin| stdin.ends_with(b"env ZELLIJ_PANE_RESURRECTED=1 restored-command\n"),
    );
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
        .find(|pane| {
            matches!(
                pane.terminal_action(),
                Some(TerminalAction::RunCommand(shell))
                    if shell.cwd.as_deref() == Some(Path::new("/restore-workspace"))
            )
        })
        .expect("the saved command should get a shell without waiting for Enter");
    for pane in &panes {
        assert_eq!(pane.env_var("ZELLIJ_PANE_RESURRECTED"), None);
    }
    assert!(matches!(
        command.terminal_action(),
        Some(TerminalAction::RunCommand(shell))
            if shell.command == Path::new("/configured-shell") && !shell.hold_on_close
    ));
    command.output(PROMPT);
    command.wait_for_stdin(
        "the shell starts the saved command without Enter",
        |stdin| stdin.ends_with(b"env ZELLIJ_PANE_RESURRECTED=1 restored-command 'two words'\n"),
    );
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
                let pane = restored
                    .iter()
                    .find(|pane| pane.terminal_id() == *id)
                    .unwrap();
                assert_eq!(pane.env_var("ZELLIJ_PANE_RESURRECTED"), None);
                pane.output(PROMPT);
                let expected_input =
                    format!("env ZELLIJ_PANE_RESURRECTED=1 {}\n", command.display());
                pane.wait_for_stdin("the command reached its original pane", |stdin| {
                    stdin.ends_with(expected_input.as_bytes())
                });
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
                |stdin| stdin.ends_with(b"env ZELLIJ_PANE_RESURRECTED=1 restored-command\n"),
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
        assert_eq!(floating.env_var("ZELLIJ_PANE_RESURRECTED"), None);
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

    let layout_path = zellij_utils::consts::session_layout_cache_file_name(&zellij.session_id());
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
        .with_config("session_serialization true\nserialize_pane_viewport true\ndisable_session_metadata false")
        .start();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(b"VIEWPORT_CONTENT_TO_RESTORE\r\n");
    zellij.wait_until("pane content rendered before serialization", |grid| {
        grid.contains("VIEWPORT_CONTENT_TO_RESTORE")
    });

    zellij.save_session();
    zellij.wait_for_serialized_session();
    zellij.quit();

    zellij.resurrect(TERMINAL_SIZE);
    zellij.wait_until("the resurrected shell shows its saved viewport", |grid| {
        grid.contains("VIEWPORT_CONTENT_TO_RESTORE")
    });
    zellij.quit();
}

const PRE_BARS_PLUGIN_ALIASES: &str = r#"
plugins {
    tab-bar location="zellij:tab-bar"
    status-bar location="zellij:status-bar"
    compact-bar location="zellij:compact-bar"
}
"#;

const BARS_LAYOUT: &str = r#"
layout {
    tab name="bar-test" {
        pane size=1 borderless=true { plugin location="tab-bar"; }
        pane
        pane size=1 borderless=true { plugin location="status-bar"; }
    }
}
"#;

/// Checks that both plugin bars survive a save, resurrection, and pane close without moving rows.
fn assert_bars_stay_in_place_after_closing_a_resurrected_pane(config: &str, save_explicitly: bool) {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_config(&format!(
            "session_serialization true\ndisable_session_metadata false\n{config}"
        ))
        .with_layout(LayoutInfo::Stringified(BARS_LAYOUT.to_owned()))
        .start();
    let first = zellij.expect_pty_spawn();
    first.output(PROMPT);
    for _ in 0..2 {
        zellij.send_stdin(&keys::ctrl('p'));
        zellij.send_stdin(&keys::key('n'));
        let pane = zellij.expect_pty_spawn();
        pane.output(PROMPT);
    }
    let before = zellij.wait_until("the bars and three panes are drawn", |grid| {
        grid.contains("Zellij (test") && grid.status_bar_appears() && grid.contains("Pane #3")
    });

    if save_explicitly {
        zellij.save_session();
    }
    zellij.wait_for_serialized_session();
    zellij.quit();

    zellij.resurrect(TERMINAL_SIZE);
    zellij.wait_until("the resurrected session is drawn", |grid| {
        grid.contains("Zellij (test") && grid.status_bar_appears() && grid.contains("Pane #3")
    });
    assert_eq!(
        zellij.run_cli_action(CliAction::ClosePane {
            pane_id: Some(format!("terminal_{}", first.terminal_id())),
        }),
        0
    );

    let after = zellij.wait_until("two panes and both bars are drawn", |grid| {
        grid.text.matches("Pane #").count() == 2
            && grid.contains("Zellij (test")
            && grid.status_bar_appears()
    });
    assert_eq!(
        after.row_of_line("Zellij (test"),
        before.row_of_line("Zellij (test")
    );
    assert_eq!(after.row_of_line("LOCK"), before.row_of_line("LOCK"));
    zellij.quit();
}

#[test]
fn closing_a_pane_after_resurrection_keeps_the_bars_in_place() {
    assert_bars_stay_in_place_after_closing_a_resurrected_pane("", true);
}

#[test]
fn closing_a_pane_after_periodic_resurrection_keeps_the_bars_in_place() {
    assert_bars_stay_in_place_after_closing_a_resurrected_pane("serialization_interval 1", false);
}

#[test]
fn closing_a_pane_after_resurrection_with_pre_bars_aliases_keeps_the_bars_in_place() {
    assert_bars_stay_in_place_after_closing_a_resurrected_pane(PRE_BARS_PLUGIN_ALIASES, true);
}

#[test]
fn closing_a_pane_after_periodic_resurrection_with_pre_bars_aliases_keeps_the_bars_in_place() {
    assert_bars_stay_in_place_after_closing_a_resurrected_pane(
        &format!("serialization_interval 1\n{PRE_BARS_PLUGIN_ALIASES}"),
        false,
    );
}
