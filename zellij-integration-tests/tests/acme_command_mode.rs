#![cfg(unix)]

use zellij_integration_tests::{keys, AnsiCode, TestRunner, TERMINAL_SIZE};

#[test]
fn acme_command_color_stays_on_for_repeated_commands_until_escape() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_config(
            r#"
keybinds clear-defaults=true {
    shared {
        bind "Ctrl q" { Quit; }
    }
    normal {
        bind "Ctrl t" { SwitchToMode "Tmux"; }
    }
    tmux {
        bind "n" { NewTab; }
        bind "1" { GoToTab 1; }
        bind "Esc" { SwitchToMode "Normal"; }
    }
}
"#,
        )
        .start();
    let first = zellij.expect_pty_spawn();
    first.output(b"FIRST_TAB");
    zellij.wait_until("first tab is ready", |grid| grid.contains("FIRST_TAB"));
    let blue = Some(AnsiCode::RgbCode((0xe1, 0xea, 0xff)));

    zellij.send_stdin(&keys::ctrl('t'));
    zellij.wait_until("command mode colors both bars", |grid| {
        grid.cell_style(1, 0).background == blue && grid.cell_style(1, 1).background == blue
    });
    for text in ["SECOND_TAB", "THIRD_TAB"] {
        zellij.send_stdin(b"zn"); // Ignore an unbound key, then repeat the bound command.
        zellij.expect_pty_spawn().output(text.as_bytes());
        let frame = zellij.wait_until("new tab is ready", |grid| grid.contains(text));
        assert_eq!(frame.cell_style(1, 0).background, blue);
        assert_eq!(frame.cell_style(1, 1).background, blue);
        assert!(frame.lines()[1].contains("Pane #"));
        assert!(!frame.lines()[1].contains("command"));
    }
    zellij.send_stdin(b"1");
    zellij.wait_until("first tab is blue again", |grid| {
        grid.contains("FIRST_TAB") && grid.cell_style(1, 0).background == blue
    });

    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("normal colors return after Escape", |grid| {
        grid.cell_style(1, 0).background == Some(AnsiCode::RgbCode((0xe4, 0xf6, 0xd3)))
            && grid.cell_style(1, 1).background == Some(AnsiCode::RgbCode((0xdd, 0xf7, 0xff)))
    });
    zellij.send_stdin(b"x");
    assert_eq!(
        first.wait_for_stdin("normal typing reaches the shell", |bytes| bytes
            .ends_with(b"x")),
        b"x"
    );
    zellij.quit();
}

#[test]
fn the_three_key_quit_chord_works_from_normal_and_find() {
    for finding in [false, true] {
        let mut zellij = TestRunner::new(TERMINAL_SIZE)
            .with_config(
                r#"
on_quit "ask_quit"
keybinds clear-defaults=true {
    shared_except "locked" "tmux" {
        bind "Ctrl t" { SwitchToMode "Tmux"; }
    }
    tmux {
        bind "Ctrl x" { SwitchToMode "Locked"; }
        bind "/" { SwitchToMode "EnterSearch"; SearchInput 0; }
    }
    locked {
        bind "Ctrl c" { Quit; }
        bind "Ctrl t" { SwitchToMode "Tmux"; }
        bind "Esc" { SwitchToMode "Normal"; }
    }
}
"#,
            )
            .start();
        let terminal = zellij.expect_pty_spawn();
        terminal.output(b"needle");
        zellij.wait_until("terminal is ready", |grid| grid.contains("needle"));

        zellij.send_stdin(&keys::ctrl('c'));
        terminal.wait_for_stdin("Ctrl+c by itself still reaches the shell", |bytes| {
            bytes.contains(&0x03)
        });
        if finding {
            zellij.send_stdin(b"\x14/needle");
            let find = |grid: &zellij_integration_tests::GridSnapshot| {
                grid.contains("find: needle▏  1 match")
            };
            zellij.wait_until("the Find prompt is active", find);
            zellij.send_stdin(b"\x14\x18");
            let locked = zellij.wait_until("the temporary lock suspends Find", |grid| {
                grid.contains("■ Pane #1")
                    && grid.cell_style(1, 0).background
                        == Some(AnsiCode::RgbCode((0xe1, 0xea, 0xff)))
            });
            assert_eq!(
                locked.cell_style(1, 1).background,
                Some(AnsiCode::RgbCode((0xe1, 0xea, 0xff)))
            );
            zellij.send_stdin(&keys::ESC);
            zellij.wait_until("canceling the lock resumes the same Find", find);
        }
        zellij.send_stdin(b"\x14\x18\x03");
        zellij.wait_until("the full chord opens the quit dialog", |grid| {
            grid.contains("Close this window?")
        });
        zellij.send_stdin(&keys::ENTER);
        zellij.wait_for_main_client_to_exit();
    }
}

#[test]
fn returning_to_locked_as_the_base_mode_restores_the_usual_colors() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_config(
            r#"
default_mode "locked"
keybinds clear-defaults=true {
    shared {
        bind "Ctrl q" { Quit; }
    }
    locked {
        bind "Ctrl t" { SwitchToMode "Tmux"; }
    }
    tmux {
        bind "Ctrl x" { SwitchToMode "Locked"; }
    }
}
"#,
        )
        .start();
    zellij.expect_pty_spawn().output(b"ready");
    let normal_colors = |grid: &zellij_integration_tests::GridSnapshot| {
        grid.cell_style(1, 0).background == Some(AnsiCode::RgbCode((0xe4, 0xf6, 0xd3)))
            && grid.cell_style(1, 1).background == Some(AnsiCode::RgbCode((0xdd, 0xf7, 0xff)))
    };
    zellij.wait_until("the session starts Locked with normal colors", |grid| {
        grid.contains("ready") && normal_colors(grid)
    });
    zellij.send_stdin(&keys::ctrl('t'));
    zellij.wait_until("the prefix turns both bars blue", |grid| {
        let blue = Some(AnsiCode::RgbCode((0xe1, 0xea, 0xff)));
        grid.cell_style(1, 0).background == blue && grid.cell_style(1, 1).background == blue
    });
    zellij.send_stdin(&keys::ctrl('x'));
    zellij.wait_until(
        "returning to base Locked is not a temporary lock",
        normal_colors,
    );
    zellij.quit();
}
