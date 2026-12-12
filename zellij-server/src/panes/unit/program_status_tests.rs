use super::*;
use std::time::Duration;

fn report(status: &mut ProgramStatus, body: &str, now: Instant) {
    status.preprocess(format!("\x1b]7501;{body}\x1b\\").as_bytes(), now);
}

#[test]
fn application_activity_overrides_shell_without_restarting_the_clock() {
    let now = Instant::now();
    let later = now + Duration::from_secs(5);
    let mut status = ProgramStatus::default();
    status.preprocess(b"\x1b]133;C\x07", now);
    assert_eq!(status.busy_since(), Some(now));
    report(&mut status, "state=idle", now);
    assert_eq!(status.busy_since(), None);
    report(&mut status, "state=working", now);
    report(&mut status, "state=working:msg=d29yaw", later);
    assert_eq!(status.busy_since(), Some(now));
    for inactive in ["blocked", "idle", "done", "error"] {
        report(&mut status, &format!("state={inactive}"), later);
        status.preprocess(b"\x1b]133;C\x07", later);
        assert_eq!(status.busy_since(), None);
        report(&mut status, "state=working", later);
        assert_eq!(status.busy_since(), Some(later));
    }
}

#[test]
fn shell_fallback_requires_a_fresh_boundary_after_root_clear() {
    let now = Instant::now();
    let mut status = ProgramStatus::default();
    status.preprocess(b"\x1b]133;C\x07", now);
    report(&mut status, "state=working", now);
    report(&mut status, "state=clear", now);
    status.preprocess(b"\x1b]133;C\x07", now);
    assert_eq!(status.busy_since(), None);
    status.preprocess(b"\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C\x07", now);
    assert_eq!(status.busy_since(), Some(now));
    status.preprocess(b"\x1b]133;D;0\x07", now);
    assert_eq!(status.busy_since(), None);
}

#[test]
fn named_records_share_one_clock_and_clear_only_their_subtree() {
    let now = Instant::now();
    let later = now + Duration::from_secs(10);
    let mut status = ProgramStatus::default();
    report(&mut status, "state=idle:app=build", now);
    report(&mut status, "state=working:id=build/test", now);
    report(&mut status, "state=blocked:id=other", later);
    report(&mut status, "state=working:id=second", later);
    assert_eq!(status.busy_since(), Some(now));
    assert_eq!(status.app("build/test"), Some("build"));
    report(&mut status, "state=idle:app=deploy", later);
    assert_eq!(status.app("build/test"), Some("deploy"));
    report(&mut status, "state=clear:id=build", later);
    assert!(!status.records.contains_key("build/test"));
    assert!(status.records.contains_key("other"));
    assert_eq!(status.busy_since(), Some(now));
    report(&mut status, "state=done:id=second", later);
    assert_eq!(status.busy_since(), None);
    report(&mut status, "state=working:id=other", later);
    assert_eq!(status.busy_since(), Some(later));
}

#[test]
fn prompt_and_exit_expire_active_records_but_outcomes_do_not_own_the_next_command() {
    let now = Instant::now();
    for prompt in [true, false] {
        let mut status = ProgramStatus::default();
        for state in ["idle", "working", "blocked", "done", "error"] {
            report(&mut status, &format!("state={state}:id={state}"), now);
        }
        if prompt {
            status.preprocess(b"\x1b]133;A\x07", now);
        } else {
            status.process_exited();
        }
        assert_eq!(status.records.len(), 2);
        assert!(status.records.contains_key("done"));
        assert!(status.records.contains_key("error"));
        assert_eq!(status.busy_since(), None);
        status.preprocess(b"\x1b]133;C\x07", now);
        assert_eq!(status.busy_since(), Some(now));
    }
}

#[test]
fn only_a_full_reset_discards_records() {
    let now = Instant::now();
    let mut status = ProgramStatus::default();
    report(&mut status, "state=working", now);
    for sequence in [b"\x1b[!p".as_slice(), b"\x1b[2J", b"\x1b[?1049h", b"\x1b[?1049l"] {
        assert_eq!(status.preprocess(sequence, now), sequence);
        assert_eq!(status.busy_since(), Some(now));
    }
    status.preprocess(b"\x1bc", now);
    assert!(status.records.is_empty());
    assert_eq!(status.busy_since(), None);
}

#[test]
fn valid_reports_replace_metadata_and_duplicate_keys_use_the_last_value() {
    let now = Instant::now();
    let mut status = ProgramStatus::default();
    report(&mut status, "state=blocked:app=agent:kind=permission:progress=42:title=dGl0bGU=:msg=dGV4dA==", now);
    let record = &status.records[""];
    assert_eq!(record.title.as_deref(), Some("title"));
    assert_eq!(record.message.as_deref(), Some("text"));
    assert_eq!(record.kind.as_deref(), Some("permission"));
    assert_eq!(record.progress, Some(42));
    report(&mut status, "state=working:state=done:unknown=value:malformed:app=bad/name", now);
    let record = &status.records[""];
    assert_eq!(record.state, Activity::Done);
    assert!(record.app.is_none());
    assert!(record.message.is_none());
    assert!(record.title.is_none());
    assert!(record.kind.is_none());
    assert!(record.progress.is_none());
    assert_eq!(status.busy_since(), None);
}

#[test]
fn invalid_reports_leave_records_and_activity_unchanged() {
    let now = Instant::now();
    let later = now + Duration::from_secs(5);
    let mut status = ProgramStatus::default();
    report(&mut status, "state=working:app=keep", now);
    let mut invalid = vec![
        "state=future".to_owned(),
        "msg=dGV4dA==".to_owned(),
        "state=done:id=".to_owned(),
        "state=done:id = ".to_owned(),
        "state=done:id=/bad".to_owned(),
        "state=done:id=bad/".to_owned(),
        "state=done:id=bad//child".to_owned(),
        "state=done:id=bad!".to_owned(),
        "state=done:id=a/b/c/d/e/f/g/h/i".to_owned(),
        "state=done:msg=A".to_owned(),
        "state=done:msg=/w==".to_owned(),
        "state=done:title=Cg==".to_owned(),
        "state=done:msg=wog=".to_owned(),
        "state=done:msg=CQ==:msg=b2s=".to_owned(),
        "state=done:abcdefghijklmnopq=value".to_owned(),
    ];
    invalid.push(format!("state=done:id={}", "a".repeat(33)));
    invalid.push(format!("state=done:app={}", "a".repeat(33)));
    invalid.push(format!("state=done:title={}", BASE64.encode(vec![b'a'; 193])));
    invalid.push(format!("state=done:msg={}", BASE64.encode(vec![b'a'; 2049])));
    for body in invalid {
        let wire = format!("\x1b]7501;{body}\x1b\\");
        assert!(status.preprocess(wire.as_bytes(), later).is_empty(), "{body}");
        assert_eq!(status.records.len(), 1, "{body}");
        assert_eq!(status.records[""].app.as_deref(), Some("keep"), "{body}");
        assert_eq!(status.busy_since(), Some(now), "{body}");
    }
}

#[test]
fn record_cap_evicts_the_least_recently_updated_record_and_recomputes_activity() {
    let now = Instant::now();
    let mut status = ProgramStatus::default();
    report(&mut status, "state=working:id=oldest", now);
    for id in 1..MAX_RECORDS {
        report(&mut status, &format!("state=done:id={id}"), now);
    }
    report(&mut status, "state=done:id=new", now);
    assert_eq!(status.records.len(), MAX_RECORDS);
    assert!(!status.records.contains_key("oldest"));
    assert_eq!(status.busy_since(), None);
    report(&mut status, "state=done:id=1", now);
    report(&mut status, "state=done:id=newest", now);
    assert!(status.records.contains_key("1"));
    assert!(!status.records.contains_key("2"));
}

#[test]
fn reports_are_atomic_across_every_chunk_boundary_and_both_terminators() {
    let now = Instant::now();
    for terminator in ["\x07", "\x1b\\"] {
        let wire = format!("before\x1b]7501;state=working{terminator}after");
        for split in 0..=wire.len() {
            let mut status = ProgramStatus::default();
            let mut output = status.preprocess(&wire.as_bytes()[..split], now);
            output.extend(status.preprocess(&wire.as_bytes()[split..], now));
            assert_eq!(output, wire.as_bytes());
            assert_eq!(status.busy_since(), Some(now));
        }
    }
}

#[test]
fn oversized_and_unterminated_status_never_reaches_vte_or_grows_the_capture() {
    let now = Instant::now();
    let mut status = ProgramStatus::default();
    report(&mut status, "state=working", now);
    assert!(status.preprocess(b"\x1b]7501;state=done:unknown=", now).is_empty());
    for _ in 0..10 {
        assert!(status.preprocess(&vec![b'a'; 10_000], now).is_empty());
        assert!(status.ingress.buffer.len() <= MAX_SEQUENCE_BYTES);
    }
    assert_eq!(status.busy_since(), Some(now));
    assert_eq!(status.preprocess(b"\x1b\\recovered", now), b"recovered");
    assert_eq!(status.busy_since(), Some(now));
    // Raw ignored C0 bytes still count toward the wire limit.
    let wire = [b"\x1b]7501;state=done:".as_slice(), &vec![0; MAX_SEQUENCE_BYTES], b"\x07"].concat();
    assert!(status.preprocess(&wire, now).is_empty());
    assert_eq!(status.busy_since(), Some(now));
}

#[test]
fn exact_sequence_limit_is_accepted_but_one_more_byte_is_rejected() {
    let now = Instant::now();
    for terminator in [b"\x07".as_slice(), b"\x1b\\"] {
        let prefix = b"\x1b]7501;state=working:unknown=";
        for extra in [0, 1] {
            let wire = [prefix.as_slice(), &vec![b'a'; MAX_SEQUENCE_BYTES - prefix.len() - terminator.len() + extra], terminator].concat();
            let mut status = ProgramStatus::default();
            let expected = if extra == 0 { wire.as_slice() } else { &[] };
            assert_eq!(status.preprocess(&wire, now), expected);
            assert_eq!(status.busy_since(), if extra == 0 { Some(now) } else { None });
        }
    }
}

#[test]
fn queries_and_other_escape_sequences_keep_their_order_and_do_not_acquire_ownership() {
    let now = Instant::now();
    let mut status = ProgramStatus::default();
    let wire = b"\x1b]133;C\x07\x1b]7501;?\x1b\\\x1b[c\x1b]9;4;3\x07\x1b]2;title\x07";
    let mut output = Vec::new();
    for byte in wire {
        output.extend(status.preprocess(&[*byte], now));
    }
    assert_eq!(output, wire);
    assert!(!status.application_owned);
    assert_eq!(status.busy_since(), Some(now));
    let large_clipboard = [b"\x1b]52;c;".as_slice(), &vec![b'a'; 10_000], b"\x1b\\"].concat();
    assert_eq!(status.preprocess(&large_clipboard, now), large_clipboard);
}

#[test]
fn aborted_reports_and_status_lookalikes_inside_other_strings_are_not_applied() {
    let now = Instant::now();
    for wire in [
        b"\x1b]7501;state=working\x18".as_slice(),
        b"\x1b]7501;state=working\x1b[m",
        b"\x1b_Gfake;\x1b]7501;state=working\x07\x1b\\",
        b"\x1bPfake;\x1b]7501;state=working\x07\x1b\\",
    ] {
        let mut status = ProgramStatus::default();
        status.preprocess(wire, now);
        assert_eq!(status.busy_since(), None);
        assert!(status.records.is_empty());
    }
}
