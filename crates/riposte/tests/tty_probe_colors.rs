//! End-to-end real OS PTY regression tests for startup terminal background probing (`OSC 11`),
//! truecolor dashboard rendering, and leaked-reply isolation on Unix hosts (including macOS, where
//! `poll(2)` on `/dev/tty` returns `POLLNVAL` and requires probing the concrete slave PTY resolved
//! via `ttyname(3)`).

#![cfg(unix)]

use std::time::Duration;

use riposte_app::program::{ProgramRunner, ProgramSpec, SystemProgramRunner};

const PTY_DRIVER: &str = r#"
import fcntl, os, pty, re, select, signal, struct, sys, termios, time

bin_path = sys.argv[1]
term = sys.argv[2]
colorterm = sys.argv[3]
no_color = sys.argv[4]
osc_reply = sys.argv[5].encode("latin1").decode("unicode_escape").encode("latin1")
delay_ms = int(sys.argv[6])
inject_after_render = sys.argv[7] == "1"
late_tail = sys.argv[8].encode("latin1").decode("unicode_escape").encode("latin1") if len(sys.argv) > 8 else b""
wt_session = sys.argv[9] if len(sys.argv) > 9 else ""

pid, master = pty.fork()
if pid == 0:
    os.environ["TERM"] = term
    if colorterm:
        os.environ["COLORTERM"] = colorterm
    else:
        os.environ.pop("COLORTERM", None)
    if no_color:
        os.environ["NO_COLOR"] = no_color
    else:
        os.environ.pop("NO_COLOR", None)
    for key in ("TMUX", "STY", "TERM_PROGRAM", "WT_SESSION", "RIPOSTE_AMBIGUOUS_WIDE"):
        os.environ.pop(key, None)
    if wt_session:
        os.environ["WT_SESSION"] = wt_session
    os.execv(bin_path, [bin_path, "--demo"])
else:
    fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 120, 0, 0))
    buf = bytearray()
    replied = False
    late_injected = False
    late_injected_at = None
    quit_sent = False
    exit_code = None
    t0 = time.monotonic()

    while time.monotonic() - t0 < 5.0:
        r, _, _ = select.select([master], [], [], 0.02)
        if r:
            try:
                chunk = os.read(master, 8192)
                if not chunk:
                    break
                buf.extend(chunk)
            except OSError:
                break

        if not inject_after_render and not replied and b"\x1b]11;?" in buf:
            if delay_ms > 0:
                time.sleep(delay_ms / 1000.0)
            os.write(master, osc_reply)
            replied = True

        if inject_after_render and not late_injected and b"Needs you" in buf:
            # Dashboard is live and EventStream is active; inject late OSC 11 + OSC 7501 + DA1.
            if delay_ms > 0:
                time.sleep(delay_ms / 1000.0)
            os.write(master, osc_reply)
            late_injected = True
            late_injected_at = time.monotonic()

        if (not inject_after_render) and late_tail and replied and not late_injected and b"Needs you" in buf:
            # Inject the second half of a reply split across the startup probe boundary.
            os.write(master, late_tail)
            late_injected = True
            late_injected_at = time.monotonic()

        ready_to_quit = (
            (not inject_after_render and not late_tail and b"Needs you" in buf)
            or (
                (inject_after_render or bool(late_tail))
                and late_injected
                and late_injected_at is not None
                and time.monotonic() - late_injected_at >= 0.15
            )
        )
        if not quit_sent and ready_to_quit:
            # Give the event loop a brief moment to surface any unintended dialog before quitting.
            if not inject_after_render:
                time.sleep(0.08)
                while True:
                    r2, _, _ = select.select([master], [], [], 0.01)
                    if not r2:
                        break
                    try:
                        chunk = os.read(master, 8192)
                        if not chunk:
                            break
                        buf.extend(chunk)
                    except OSError:
                        break
            os.write(master, b"q")
            quit_sent = True

        if quit_sent:
            done, status = os.waitpid(pid, os.WNOHANG)
            if done != 0:
                exit_code = os.waitstatus_to_exitcode(status)
                break

    if exit_code is None:
        # Drain briefly in case child exited right after reading `q`.
        for _ in range(50):
            done, status = os.waitpid(pid, os.WNOHANG)
            if done != 0:
                exit_code = os.waitstatus_to_exitcode(status)
                break
            r, _, _ = select.select([master], [], [], 0.02)
            if r:
                try:
                    chunk = os.read(master, 8192)
                    if chunk:
                        buf.extend(chunk)
                except OSError:
                    pass

    os.close(master)
    if exit_code is None:
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                os.kill(pid, sig)
            except ProcessLookupError:
                break
            for _ in range(25):
                done, status = os.waitpid(pid, os.WNOHANG)
                if done != 0:
                    exit_code = os.waitstatus_to_exitcode(status)
                    break
                time.sleep(0.02)
            if exit_code is not None:
                break

    s = bytes(buf)
    fg_rgb = re.findall(rb"\x1b\[[0-9;]*38;2;[0-9;]+m", s)
    bg_rgb = re.findall(rb"\x1b\[[0-9;]*48;2;[0-9;]+m", s)
    idx_col = re.findall(rb"\x1b\[[0-9;]*38;5;[0-9]+m", s)
    has_dark_needs_you = b"38;2;255;210;112" in s
    has_dark_good = b"38;2;118;216;155" in s
    has_dark_tint = b"48;2;46;47;62" in s
    has_light_needs_you = b"38;2;120;80;0" in s
    # Strip ANSI SGR/cursor codes for checking whether unintended dialogs or Find opened.
    plain = re.sub(rb"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)", b"", s)
    opened_confirm = b"Confirm approval" in plain or b"Confirm merge" in plain or b"Confirm go ahead" in plain
    opened_find = b"Find:" in plain or b"kinds=permission" in plain
    no_hold_msg = b"No go-ahead pending" in plain

    print(
        f"replied={int(replied)} late={int(late_injected)} quit={int(quit_sent)} "
        f"exit={exit_code} fg_rgb={len(fg_rgb)} bg_rgb={len(bg_rgb)} idx={len(idx_col)} "
        f"dark_ny={int(has_dark_needs_you)} dark_good={int(has_dark_good)} "
        f"dark_tint={int(has_dark_tint)} light_ny={int(has_light_needs_you)} "
        f"confirm={int(opened_confirm)} find={int(opened_find)} no_hold={int(no_hold_msg)}"
    )
"#;

async fn run_pty_probe(
    term: &str,
    colorterm: &str,
    no_color: &str,
    osc_reply_escaped: &str,
    delay_ms: u32,
    inject_after_render: bool,
) -> Result<String, String> {
    run_pty_probe_split(
        term,
        colorterm,
        no_color,
        osc_reply_escaped,
        delay_ms,
        inject_after_render,
        "",
    )
    .await
}

async fn run_pty_probe_split(
    term: &str,
    colorterm: &str,
    no_color: &str,
    osc_reply_escaped: &str,
    delay_ms: u32,
    inject_after_render: bool,
    late_tail_escaped: &str,
) -> Result<String, String> {
    run_pty_probe_with_wt_session(
        term,
        colorterm,
        no_color,
        osc_reply_escaped,
        delay_ms,
        inject_after_render,
        late_tail_escaped,
        "",
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_pty_probe_with_wt_session(
    term: &str,
    colorterm: &str,
    no_color: &str,
    osc_reply_escaped: &str,
    delay_ms: u32,
    inject_after_render: bool,
    late_tail_escaped: &str,
    wt_session: &str,
) -> Result<String, String> {
    let runner = SystemProgramRunner;
    let spec = ProgramSpec::new("python3")
        .args([
            "-c",
            PTY_DRIVER,
            env!("CARGO_BIN_EXE_riposte"),
            term,
            colorterm,
            no_color,
            osc_reply_escaped,
            &delay_ms.to_string(),
            if inject_after_render { "1" } else { "0" },
            late_tail_escaped,
            wt_session,
        ])
        .timeout(Some(Duration::from_secs(15)));
    let output = runner
        .run(&spec)
        .await
        .map_err(|err| format!("run python3 PTY driver: {err}"))?;
    if output.status_code != 0 {
        return Err(format!(
            "PTY driver failed (exit {}, stderr: {})",
            output.status_code,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[tokio::test]
async fn real_pty_probes_dark_truecolor_tint_and_opens_no_spurious_dialogs() {
    // Include hex channels with `a`, `d`, `f`, `g`, `/` plus full Rex OSC 7501 reply and DA1.
    let summary = run_pty_probe(
        "xterm-ghostty",
        "",
        "",
        r"\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b]7501;version=1:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\\x1b[?62;22c",
        15,
        false,
    )
    .await
    .expect("dark PTY probe");

    assert!(
        summary.contains("replied=1") && summary.contains("quit=1") && summary.contains("exit=0"),
        "expected clean render and exit=0 after OSC 11 + OSC 7501 reply, got: {summary}"
    );
    assert!(
        summary.contains("dark_ny=1")
            && summary.contains("dark_good=1")
            && summary.contains("dark_tint=1"),
        "expected dark TrueColor roles and selected-row tint, got: {summary}"
    );
    assert!(
        summary.contains("confirm=0")
            && summary.contains("find=0")
            && summary.contains("no_hold=0"),
        "startup probe reply must never trigger Go ahead, Find, or shortcuts, got: {summary}"
    );
}

#[tokio::test]
async fn real_pty_late_probe_reply_never_opens_dialog_or_find() {
    // Inject malformed non-ASCII OSC (`ESC ] 11;é`) + OSC 11 (with `a`, `d`, `f`, `g`, `/`) + Rex
    // OSC 7501 + DA1 AFTER the dashboard is already live (past the 100 ms probe deadline).
    let summary = run_pty_probe(
        "xterm-rex",
        "truecolor",
        "",
        r"\x1b]11;\xc3\xa9;rgb:1a1a/2d2d/3f3f\x07\x1b]7501;version=1:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\\x1b[?62;22c",
        20,
        true,
    )
    .await
    .expect("late reply PTY probe");

    assert!(
        summary.contains("late=1") && summary.contains("quit=1") && summary.contains("exit=0"),
        "expected late reply injection followed by clean q quit, got: {summary}"
    );
    assert!(
        summary.contains("confirm=0")
            && summary.contains("find=0")
            && summary.contains("no_hold=0"),
        "late OSC 11 / OSC 7501 / non-ASCII replies must never trigger dialogs, Find, or actions, got: {summary}"
    );
}

#[tokio::test]
async fn real_pty_split_probe_boundary_osc_never_opens_dialog() {
    // Case A: probe consumes only bare `ESC` before timeout; remainder arrives once TUI is live.
    let bare_esc = run_pty_probe_split(
        "xterm-ghostty",
        "truecolor",
        "",
        r"\x1b",
        10,
        false,
        r"]11;rgb:1a1a/2d2d/3f3f\x07",
    )
    .await
    .expect("bare ESC split PTY probe");
    assert!(
        bare_esc.contains("replied=1")
            && bare_esc.contains("late=1")
            && bare_esc.contains("quit=1")
            && bare_esc.contains("exit=0")
            && bare_esc.contains("confirm=0")
            && bare_esc.contains("find=0")
            && bare_esc.contains("no_hold=0"),
        "bare ESC split across probe timeout must never trigger dialogs or actions, got: {bare_esc}"
    );

    // Case B: `DA1` terminates probe cleanly (`timed_out=false`) alongside an incomplete OSC;
    // the trailing RGB payload arrives after TUI enters the event loop.
    let da1_split = run_pty_probe_split(
        "xterm-ghostty",
        "truecolor",
        "",
        r"\x1b[?62;22c\x1b]11;rgb:1a1a",
        10,
        false,
        r"/2d2d/3f3f\x07",
    )
    .await
    .expect("DA1 + incomplete OSC split PTY probe");
    assert!(
        da1_split.contains("replied=1")
            && da1_split.contains("late=1")
            && da1_split.contains("quit=1")
            && da1_split.contains("exit=0")
            && da1_split.contains("confirm=0")
            && da1_split.contains("find=0")
            && da1_split.contains("no_hold=0"),
        "incomplete OSC paired with DA1 must never trigger dialogs or actions, got: {da1_split}"
    );
}

#[tokio::test]
async fn real_pty_probes_light_rgba_and_honors_no_color() {
    let light_summary = run_pty_probe(
        "xterm-256color",
        "truecolor",
        "",
        r"\x1b]11;rgba:efef/f1f1/f5f5/ffff\x1b\\\x1b[?62;22c",
        10,
        false,
    )
    .await
    .expect("light PTY probe");
    assert!(
        light_summary.contains("replied=1")
            && light_summary.contains("quit=1")
            && light_summary.contains("exit=0")
            && light_summary.contains("light_ny=1")
            && light_summary.contains("confirm=0"),
        "expected light NeedsYou RGB (#785000) with clean exit and no spurious dialog, got: {light_summary}"
    );

    let no_color_summary = run_pty_probe(
        "xterm-ghostty",
        "truecolor",
        "1",
        r"\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b[?62;22c",
        0,
        false,
    )
    .await
    .expect("NO_COLOR PTY probe");
    assert!(
        no_color_summary.contains("quit=1")
            && no_color_summary.contains("exit=0")
            && no_color_summary.contains("fg_rgb=0")
            && no_color_summary.contains("bg_rgb=0")
            && no_color_summary.contains("idx=0"),
        "NO_COLOR=1 must render cleanly, exit 0, and emit zero color sequences, got: {no_color_summary}"
    );
}

#[tokio::test]
async fn real_pty_probes_dark_truecolor_under_windows_terminal_wt_session() {
    // Windows Terminal (including WSL 2) sets TERM=xterm-256color and WT_SESSION without COLORTERM.
    let summary = run_pty_probe_with_wt_session(
        "xterm-256color",
        "",
        "",
        r"\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b[?61;6;7;21;22;23;24;28;32;42c",
        15,
        false,
        "",
        "00000000-0000-0000-0000-000000000001",
    )
    .await
    .expect("WT_SESSION PTY probe");

    assert!(
        summary.contains("replied=1") && summary.contains("quit=1") && summary.contains("exit=0"),
        "expected clean render and exit=0 for WT_SESSION, got: {summary}"
    );
    assert!(
        summary.contains("dark_ny=1")
            && summary.contains("dark_good=1")
            && summary.contains("dark_tint=1"),
        "expected dark TrueColor roles and selected-row tint under WT_SESSION, got: {summary}"
    );
    assert!(
        summary.contains("confirm=0")
            && summary.contains("find=0")
            && summary.contains("no_hold=0"),
        "WT_SESSION probe reply must never trigger dialogs or shortcuts, got: {summary}"
    );
}
