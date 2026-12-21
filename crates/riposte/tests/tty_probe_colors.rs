//! End-to-end real OS PTY regression tests for startup terminal background probing (`OSC 11`)
//! and truecolor dashboard rendering on Unix hosts (including macOS, where `poll(2)` on `/dev/tty`
//! returns `POLLNVAL` and requires probing the concrete slave PTY resolved via `ttyname(3)`).

#![cfg(unix)]

use std::time::Duration;

use riposte_app::program::{ProgramRunner, ProgramSpec, SystemProgramRunner};

const PTY_DRIVER: &str = r#"
import fcntl, os, pty, re, select, signal, struct, sys, termios, time

bin_path = sys.argv[1]
term = sys.argv[2]
colorterm = sys.argv[3]
no_color = sys.argv[4]
osc11_reply = sys.argv[5].encode("latin1").decode("unicode_escape").encode("latin1")
delay_ms = int(sys.argv[6])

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
    for key in ("TMUX", "STY", "TERM_PROGRAM", "RIPOSTE_AMBIGUOUS_WIDE"):
        os.environ.pop(key, None)
    os.execv(bin_path, [bin_path, "--demo"])
else:
    fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 120, 0, 0))
    buf = bytearray()
    replied = False
    quit_sent = False
    t0 = time.monotonic()
    while time.monotonic() - t0 < 4.0:
        r, _, _ = select.select([master], [], [], 0.02)
        if r:
            try:
                chunk = os.read(master, 8192)
                if not chunk:
                    break
                buf.extend(chunk)
            except OSError:
                break
        if not replied and b"\x1b]11;?" in buf:
            if delay_ms > 0:
                time.sleep(delay_ms / 1000.0)
            os.write(master, osc11_reply)
            replied = True
        if not quit_sent and b"Needs you" in buf:
            os.write(master, b"q")
            quit_sent = True
    os.close(master)
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            break
        for _ in range(20):
            done, _ = os.waitpid(pid, os.WNOHANG)
            if done != 0:
                break
            time.sleep(0.02)
        else:
            continue
        break
    s = bytes(buf)
    fg_rgb = re.findall(rb"\x1b\[[0-9;]*38;2;[0-9;]+m", s)
    bg_rgb = re.findall(rb"\x1b\[[0-9;]*48;2;[0-9;]+m", s)
    idx_col = re.findall(rb"\x1b\[[0-9;]*38;5;[0-9]+m", s)
    has_dark_needs_you = b"38;2;255;210;112" in s
    has_dark_good = b"38;2;118;216;155" in s
    has_dark_tint = b"48;2;46;47;62" in s
    has_light_needs_you = b"38;2;120;80;0" in s
    print(
        f"replied={int(replied)} quit={int(quit_sent)} "
        f"fg_rgb={len(fg_rgb)} bg_rgb={len(bg_rgb)} idx={len(idx_col)} "
        f"dark_ny={int(has_dark_needs_you)} dark_good={int(has_dark_good)} "
        f"dark_tint={int(has_dark_tint)} light_ny={int(has_light_needs_you)}"
    )
"#;

async fn run_pty_probe(
    term: &str,
    colorterm: &str,
    no_color: &str,
    osc11_reply_escaped: &str,
    delay_ms: u32,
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
            osc11_reply_escaped,
            &delay_ms.to_string(),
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
async fn real_pty_probes_dark_truecolor_and_tint_even_with_delayed_reply_and_no_colorterm() {
    let summary = run_pty_probe(
        "xterm-ghostty",
        "",
        "",
        r"\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b[?62;22c",
        15,
    )
    .await
    .expect("dark PTY probe");

    assert!(
        summary.contains("replied=1"),
        "expected OSC 11 probe query over real PTY, got: {summary}"
    );
    assert!(
        summary.contains("dark_ny=1"),
        "expected dark NeedsYou RGB (#FFD270), got: {summary}"
    );
    assert!(
        summary.contains("dark_good=1"),
        "expected dark Good RGB (#76D89B), got: {summary}"
    );
    assert!(
        summary.contains("dark_tint=1"),
        "expected dark selected-row tint (#2E2F3E), got: {summary}"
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
    )
    .await
    .expect("light PTY probe");
    assert!(
        light_summary.contains("replied=1") && light_summary.contains("light_ny=1"),
        "expected light NeedsYou RGB (#785000) from rgba OSC 11 reply, got: {light_summary}"
    );

    let no_color_summary = run_pty_probe(
        "xterm-ghostty",
        "truecolor",
        "1",
        r"\x1b]11;rgb:1e1e/1e1e/2e2e\x07\x1b[?62;22c",
        0,
    )
    .await
    .expect("NO_COLOR PTY probe");
    assert!(
        no_color_summary.contains("fg_rgb=0")
            && no_color_summary.contains("bg_rgb=0")
            && no_color_summary.contains("idx=0"),
        "NO_COLOR=1 must emit zero color escape sequences, got: {no_color_summary}"
    );
}
