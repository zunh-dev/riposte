#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::{AttentionGroup, DemoBackend, Dialog, Inbox, decisions, initialize};
use gpui_cn::terminal::{TerminalInput, input::KeyAction};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, Focusable, TestAppContext, Window, px,
    size,
};
use riposte_app::backend::AutoExposureSnapshot;
use riposte_core::agent::HoldVerification;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

#[gpui_kit::test]
fn toolbar_icon_matches_display_scale(cx: &mut TestAppContext) {
    cx.update(|cx| {
        for (scale, side) in [(1., 29), (2., 58)] {
            let frame = super::icons::render_logo(scale, cx).expect("valid embedded SVG");
            let pixels = gpui_kit::DevicePixels(side);
            assert_eq!(frame.size(0), size(pixels, pixels));
            let rgba = frame.as_bytes(0).expect("logo pixels");
            assert!(
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| (1..255).contains(&p[3])),
                "the outer curve needs partial pixel coverage"
            );
        }
    });
}

struct TestInbox {
    window: AnyWindowHandle,
    view: Entity<Inbox>,
    client: Arc<DemoBackend>,
    _runtime: Runtime,
}
impl TestInbox {
    fn new(cx: &mut TestAppContext) -> Self {
        cx.update(initialize);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = Arc::new(DemoBackend::new());
        let build = client.clone();
        let handle = runtime.handle().clone();
        let mut view = None;
        let window = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
            let v = cx.new(|cx| {
                Inbox::new(
                    build.clone(),
                    handle.clone(),
                    Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    w,
                    cx,
                )
            });
            view = Some(v.clone());
            gpui_kit::base::Root::new(v, w, cx)
        });
        let view = view.unwrap();
        let app = Self {
            view,
            window: window.into(),
            client,
            _runtime: runtime,
        };
        app.draw(cx);
        app
    }
    fn draw(&self, cx: &mut TestAppContext) {
        for _ in 0..3 {
            self._runtime.block_on(tokio::task::yield_now());
            cx.run_until_parked();
            cx.update_window(self.window, |_, w, cx| w.render_frame(cx))
                .unwrap();
        }
    }
    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut Inbox, &mut Window, &mut Context<Inbox>) -> R,
    ) -> R {
        cx.update_window(self.window, |_, w, cx| {
            self.view.update(cx, |v, cx| f(v, w, cx))
        })
        .unwrap()
    }
    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.draw(cx);
        cx.update_window(self.window, |_, w, cx| w.click(id, cx))
            .unwrap();
        self.draw(cx);
    }
    fn keys(&self, cx: &mut TestAppContext, keys: &str) {
        self.draw(cx);
        cx.simulate_keystrokes(self.window, keys);
        self.draw(cx);
    }
    fn wait(&self, cx: &mut TestAppContext, f: impl Fn(&Inbox, &App) -> bool) {
        let start = Instant::now();
        loop {
            self.draw(cx);
            if self.view.read_with(cx, |v, cx| f(v, cx)) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(1),
                "update never arrived: {:?}",
                self.view
                    .read_with(cx, |v, _| v.notifications.latest_entry().cloned())
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[gpui_kit::test]
fn board_search_teams_done_and_week(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "category-All PRs");
    t.update(cx, |v, _, cx| {
        assert_eq!(v.selected.as_ref().unwrap().number(), 95);
        assert!(
            v.current_pane()
                .unwrap()
                .state
                .read(cx)
                .frame()
                .text()
                .contains("Claude")
        );
        assert_eq!(
            v.visible()
                .iter()
                .filter(|i| i.group == AttentionGroup::DoneToday)
                .count(),
            5
        );
    });
    t.click(cx, "team-API");
    t.update(cx, |v, _, _| {
        assert_eq!(v.selected.as_ref().unwrap().number(), 121);
        assert!(v.visible().iter().all(|i| i.team.as_deref() == Some("API")));
    });
    t.keys(cx, "/");
    cx.simulate_input(t.window, "webhook");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert_eq!(v.visible().len(), 1);
        assert_eq!(v.selected.as_ref().unwrap().number(), 118);
        assert_eq!(v.snapshot.board.all_needs_you_count, 3);
    });
    t.click(cx, "Week");
    t.wait(cx, |v, cx| {
        v.week && !v.current_pane().unwrap().state.read(cx).is_visible()
    });
    t.click(cx, "← Older");
    t.wait(cx, |v, _| v.snapshot.week.has_next_week);
    t.click(cx, "Inbox");
    t.update(cx, |v, _, _| assert_eq!(v.query, "webhook"));
}

#[gpui_kit::test]
fn terminal_receives_agent_keys_and_parks_without_losing_state(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "pty");
    t.keys(cx, "a tab shift-tab escape ctrl-c shift-enter");
    let first = t.update(cx, |v, w, cx| {
        let p = v.current_pane().unwrap();
        assert!(p.state.read(cx).focus_handle().is_focused(w));
        let input = p.inputs.as_ref().unwrap().lock().unwrap();
        let keys = input
            .iter()
            .filter_map(|i| match i {
                TerminalInput::Key(k) if k.action == KeyAction::Press => Some(k.key.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(keys, ["a", "tab", "tab", "escape", "c", "enter"]);
        assert!(input.iter().any(TerminalInput::is_interrupt));
        p.state.clone()
    });
    t.client.set_emoji(false);
    t.wait(cx, |v, _| !v.snapshot.config.emoji);
    t.update(cx, |_, w, cx| {
        assert!(first.read(cx).focus_handle().is_focused(w))
    });
    let mac = cfg!(target_os = "macos");
    t.keys(cx, if mac { "cmd-k" } else { "ctrl-k" });
    t.update(cx, |v, _, _| {
        assert!(matches!(v.dialog, Some(Dialog::Commands)))
    });
    t.keys(cx, "escape");
    t.keys(cx, if mac { "cmd-e" } else { "alt-e" });
    t.update(cx, |v, w, cx| {
        assert!(v.expanded && first.read(cx).focus_handle().is_focused(w))
    });
    t.keys(cx, if mac { "cmd-b" } else { "alt-b" });
    t.update(cx, |v, w, _| assert!(v.focus.is_focused(w) && !v.expanded));
    t.keys(cx, if mac { "cmd-l cmd-j" } else { "alt-l alt-j" });
    t.update(cx, |v, _, cx| {
        assert!(!first.read(cx).is_visible());
        assert_eq!(v.current().unwrap().pr_key.number(), 121);
    });
    t.click(cx, "session-acme/web-app#95");
    t.update(cx, |v, _, cx| {
        assert!(first.read(cx).is_visible() && v.current_pane().unwrap().state == first)
    });
    t.keys(cx, if mac { "cmd-t" } else { "alt-t" });
    t.update(cx, |v, _, cx| {
        assert!(v.collapsed && !first.read(cx).is_visible())
    });
}

#[gpui_kit::test]
fn hold_copy_names_the_permission_method_and_clean_destination(cx: &mut TestAppContext) {
    use riposte_core::agent::{HoldActionKind, MergeMethod};
    let t = TestInbox::new(cx);
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        let hold = s
            .pr_details
            .get_mut(v.selected.as_ref().unwrap())
            .unwrap()
            .open_hold
            .as_mut()
            .unwrap();
        assert_eq!(
            decisions::hold_action(hold),
            "approve, then squash-merge into main"
        );
        hold.merge_plan.as_mut().unwrap().base_branch = " \u{202e}\t".into();
        assert_eq!(
            decisions::hold_action(hold),
            "approve, then squash-merge this PR"
        );
        hold.action_kind = HoldActionKind::Approve;
        assert_eq!(
            decisions::hold_action(hold),
            "approve this PR without merging"
        );
        hold.action_kind = HoldActionKind::Merge;
        for (method, action) in [
            (MergeMethod::Merge, "merge into Release"),
            (MergeMethod::Rebase, "rebase and merge into Release"),
            (MergeMethod::Squash, "squash-merge into Release"),
        ] {
            let plan = hold.merge_plan.as_mut().unwrap();
            plan.method = method;
            plan.base_branch = "Re\u{202e}lease".into();
            assert_eq!(decisions::hold_action(hold), action);
        }
        hold.review_lines.clear();
        v.receive(Arc::new(s), w, cx);
        assert!(
            v.choices(cx)
                .iter()
                .any(|(label, _, _)| *label == "Review merge…")
        );
    });
    t.click(cx, "Review merge…");
    t.update(cx, |_, w, _| assert!(w.try_find("Confirm merge").is_some()));
}

#[gpui_kit::test]
fn session_and_defer_dialog_name_the_requested_permission(cx: &mut TestAppContext) {
    use riposte_core::agent::{HoldActionKind, SessionSignal};
    let t = TestInbox::new(cx);
    for (kind, status, action) in [
        (
            HoldActionKind::Approve,
            "Approve?",
            "approve this PR without merging",
        ),
        (HoldActionKind::Merge, "Merge?", "squash-merge into main"),
        (
            HoldActionKind::ApproveAndMerge,
            "Approve & merge?",
            "approve, then squash-merge into main",
        ),
    ] {
        t.update(cx, |v, w, cx| {
            let mut s = (*v.snapshot).clone();
            let d = s.pr_details.get_mut(v.selected.as_ref().unwrap()).unwrap();
            d.open_hold.as_mut().unwrap().action_kind = kind;
            let SessionSignal::Hold { action_kind, .. } = &mut d.session.as_mut().unwrap().signal
            else {
                panic!("expected a hold");
            };
            *action_kind = kind;
            v.receive(Arc::new(s), w, cx);
        });
        t.draw(cx);
        t.update(cx, |_, w, _| {
            assert_eq!(
                w.find("session-acme/web-app#95").label().unwrap(),
                format!("Claude #95 · {status}")
            );
        });
        t.click(cx, "Not yet");
        t.update(cx, |_, w, _| {
            assert_eq!(
                w.find("dialog-heading").label().unwrap(),
                format!("Claude asks to {action}")
            );
            assert_eq!(
                w.try_find("hold-target").is_some(),
                kind != HoldActionKind::Approve
            );
        });
        t.keys(cx, "escape");
    }
}

#[gpui_kit::test]
fn confirmation_stays_pinned_and_enter_never_approves(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "Review approval & merge…");
    t.keys(cx, "enter");
    t.update(cx, |v, w, cx| {
        let original = v.snapshot.clone();
        let Some(Dialog::Hold { plan, .. }) = v.dialog.clone() else {
            panic!("missing hold")
        };
        assert_eq!(plan.head_sha.len(), 40);
        assert!(decisions::blocked(&original, &plan).is_none());
        for kind in [
            HoldVerification::CacheLag,
            HoldVerification::Offline,
            HoldVerification::MissingEvidence,
        ] {
            let mut s = (*original).clone();
            s.pr_details
                .get_mut(&plan.pr_key)
                .unwrap()
                .hold_verification = Some(kind);
            v.receive(Arc::new(s), w, cx);
            assert!(decisions::blocked(&v.snapshot, &plan).is_some());
            assert!(matches!(v.dialog, Some(Dialog::Hold { stale: false, .. })));
        }
        let mut s = (*original).clone();
        s.pr_details
            .get_mut(&plan.pr_key)
            .unwrap()
            .pull_request
            .head_sha = "a".repeat(40);
        v.receive(Arc::new(s), w, cx);
        assert!(decisions::blocked(&v.snapshot, &plan).is_some());
        v.receive(original, w, cx);
        assert!(matches!(&v.dialog,Some(Dialog::Hold{plan:held,stale:true,..}) if held==&plan));
    });
    t.click(cx, "dialog-close");
    t.click(cx, "Review approval & merge…");
    t.click(cx, "Confirm approval & merge");
    t.wait(cx, |v, _| {
        v.dialog.is_none() && v.current().unwrap().open_hold.is_none()
    });
    t.update(cx, |v, _, _| {
        let entry = v.notifications.latest_entry().unwrap();
        assert_eq!(entry.title, "Claude can now approve and merge");
        assert_eq!(entry.pr_key, v.selected);
        assert_eq!(v.category, Some(AttentionGroup::WithAgent));
    });
}

#[gpui_kit::test]
fn expired_and_abandoned_holds_do_not_advertise_go_ahead_and_open_dialogs_expire(
    cx: &mut TestAppContext,
) {
    let t = TestInbox::new(cx);
    let original = t.update(cx, |v, w, _| {
        assert!(w.try_find("Review approval & merge…").is_some());
        v.snapshot.clone()
    });

    // 1. Hold expires while Go-ahead dialog is already open -> confirmation blocks with exact copy.
    t.click(cx, "Review approval & merge…");
    t.update(cx, |v, w, cx| {
        let Some(Dialog::Hold { plan, .. }) = v.dialog.clone() else {
            panic!("missing hold dialog");
        };
        let mut expired = (*original).clone();
        let d = expired.pr_details.get_mut(&plan.pr_key).unwrap();
        let hold = d.open_hold.as_mut().unwrap();
        hold.heartbeat_at =
            Some(jiff::Timestamp::from_second(expired.captured_at.as_second() - 90).unwrap());
        v.receive(Arc::new(expired), w, cx);
        assert_eq!(
            decisions::blocked(&v.snapshot, &plan).as_deref(),
            Some("Hold expired. Nothing sent.")
        );
        assert!(matches!(v.dialog, Some(Dialog::Hold { stale: true, .. })));
    });
    t.click(cx, "dialog-close");

    // 2. With expired hold in Details, the go-ahead callout and shortcuts are hidden.
    t.update(cx, |v, w, _| {
        assert!(w.try_find("Review approval & merge…").is_none());
        assert!(w.try_find("Not yet").is_none());
        assert!(matches!(
            v.pr_action(super::Binding::GoAhead),
            super::Intent::Explain(_)
        ));
    });

    // 3. A verified hold whose session moved on to watching or whose SHA mismatched is also hidden.
    t.update(cx, |v, w, cx| {
        let mut watching = (*original).clone();
        let key = v.selected.clone().unwrap();
        let d = watching.pr_details.get_mut(&key).unwrap();
        d.session.as_mut().unwrap().session.watching = true;
        v.receive(Arc::new(watching), w, cx);
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert!(w.try_find("Review approval & merge…").is_none());
    });

    t.update(cx, |v, w, cx| {
        let mut mismatched = (*original).clone();
        let key = v.selected.clone().unwrap();
        let d = mismatched.pr_details.get_mut(&key).unwrap();
        d.pull_request.head_sha = "b".repeat(40);
        v.receive(Arc::new(mismatched), w, cx);
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert!(w.try_find("Review approval & merge…").is_none());
    });
}

#[gpui_kit::test]
fn question_revision_and_quit_guard(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "acme/api#121");
    t.click(cx, "Review options…");
    t.update(cx, |v, w, cx| {
        let Some(Dialog::Ask(q, _)) = v.dialog.clone() else {
            panic!("missing question")
        };
        let original = v.snapshot.clone();
        v.draft
            .update(cx, |s, cx| s.set_value("Keep the API stable", w, cx));
        let mut s = (*original).clone();
        s.pr_details
            .get_mut(&q.pr_key)
            .unwrap()
            .open_question
            .as_mut()
            .unwrap()
            .revision += 1;
        v.receive(Arc::new(s), w, cx);
        assert!(matches!(&v.dialog,Some(Dialog::Ask(held,_)) if held==&q));
        assert_eq!(v.draft.read(cx).value().as_ref(), "Keep the API stable");
        v.receive(original, w, cx);
    });
    t.click(cx, "answer-opt-1");
    t.wait(cx, |v, _| {
        v.dialog.is_none() && v.current().unwrap().open_question.is_none()
    });
    t.keys(
        cx,
        if cfg!(target_os = "macos") {
            "cmd-q"
        } else {
            "alt-q"
        },
    );
    t.update(cx, |v, _, cx| {
        assert!(matches!(v.dialog, Some(Dialog::Quit)) && v.needs_guard(cx))
    });
    t.click(cx, "Cancel");
    t.update(cx, |v, _, cx| {
        assert!(!v.current_pane().unwrap().state.read(cx).is_closed())
    });
}

#[gpui_kit::test]
fn exposure_is_acknowledged_by_reload_id_even_with_a_dialog_open(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "Not yet");
    for id in [42, 43] {
        t.client.set_auto_exposure(Some(AutoExposureSnapshot {
            exposure_id: id,
            newly_exposed_teams: vec!["WEB".to_owned()],
            newly_exposed_repos: vec![],
        }));
        t.wait(cx, |v, _| {
            v.snapshot
                .config
                .auto_exposure
                .as_ref()
                .is_some_and(|a| a.exposure_id == id)
        });
        t.click(cx, "Acknowledge");
        t.wait(cx, |v, _| v.snapshot.config.auto_exposure.is_none());
        t.update(cx, |v, _, _| {
            assert!(matches!(v.dialog, Some(Dialog::Hold { defer: true, .. })))
        });
    }
}

mod contrast {
    use crate::style::*;
    fn luminance(c: u32) -> f64 {
        let channel = |shift: u32| {
            let x = f64::from((c >> shift) & 255) / 255.;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }
    #[test]
    fn text_and_terminal_meet_contrast_targets() {
        let check = |a, b, min| {
            let (a1, b1) = (luminance(a), luminance(b));
            let ratio = (a1.max(b1) + 0.05) / (a1.min(b1) + 0.05);
            assert!(ratio >= min, "{a:x} over {b:x} has contrast {ratio}");
        };
        for c in [LIGHT, DARK] {
            for fg in [c.ink, c.second, c.sub, c.good, c.accent, c.bad, c.need] {
                for bg in [c.paper, c.side, c.soft, c.chrome, c.hover] {
                    check(fg, bg, 5.);
                }
                check(fg, c.tint, 4.5);
            }
            check(c.need, c.gold, 5.);
            check(c.on_fill, c.fill, 5.);
            for bg in [c.button, c.button_hover] {
                for fg in [c.ink, c.second, c.sub] {
                    check(fg, bg, 5.);
                }
            }
            for fg in c.ansi.into_iter().chain([c.ink, c.accent]) {
                check(fg, c.term, 5.);
            }
        }
    }
}
mod pty {
    use crate::terminal::options;
    use gpui_cn::terminal::{
        Engine, FrameSink, FrameSource, LocalPty, StartOptions, TerminalInput, TerminalStatus,
    };
    use riposte_app::program::ProgramSpec;
    use std::{
        fs::File,
        io::Write,
        time::{Duration, Instant},
    };

    // Test harness invoked in the PTY. Holding an OS file lock gives the parent
    // an independent signal that the child really exited.
    #[test]
    fn child() {
        let Some(path) = std::env::var_os("RIPOSTE_TEST_LOCK") else {
            return;
        };
        let file = File::open(path).unwrap();
        file.lock().unwrap();
        assert!(std::env::var_os("OSC7577_TOKEN").is_none());
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        writeln!(std::io::stdout(), "received-{}", line.trim()).unwrap();
        std::thread::sleep(Duration::from_secs(12));
    }

    #[test]
    fn local_process_receives_argv_and_exits_on_close() {
        let path = std::env::temp_dir().join(format!("riposte-pty-{}.lock", std::process::id()));
        let lock = File::create_new(&path).unwrap();
        let executable = std::env::current_exe().unwrap();
        let spec = ProgramSpec::new(executable.to_string_lossy())
            .args(["--exact", "tests::pty::child", "--nocapture"])
            .env("RIPOSTE_TEST_LOCK", path.to_string_lossy())
            .env("OSC7577_TOKEN", "discard");
        let opts = options(spec);
        assert!(opts.env_remove().iter().any(|k| k == "OSC7577_TOKEN"));
        let engine = Engine::new(LocalPty::new(opts.clone()), opts.engine().clone());
        let (sink, _) = FrameSink::new();
        let handle = Box::new(engine)
            .start(sink.clone(), StartOptions::default())
            .unwrap();
        handle.input(TerminalInput::Text("ping\r".into())).unwrap();
        let start = Instant::now();
        loop {
            if let Some(frame) = sink.take() {
                assert!(
                    matches!(
                        frame.status,
                        TerminalStatus::Starting | TerminalStatus::Live
                    ),
                    "{:?}",
                    frame.status
                );
                if frame.frame.text().contains("received-ping") {
                    break;
                }
                handle.request_frame();
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "PTY did not answer"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(lock.try_lock().is_err());
        handle.set_visible(false);
        handle.close();
        while lock.try_lock().is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(9),
                "child still owns its lock"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(lock);
        std::fs::remove_file(path).unwrap();
    }
}
#[gpui_kit::test]
fn palette_picker_and_stop_do_not_retarget_the_linked_agent(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.keys(
        cx,
        if cfg!(target_os = "macos") {
            "cmd-k"
        } else {
            "ctrl-k"
        },
    );
    cx.simulate_input(t.window, "pick");
    t.keys(cx, "enter");
    t.click(cx, "codex");
    let terminal = t.update(cx, |v, _, _| {
        let d = v.current().unwrap();
        assert_eq!(v.overrides[&d.pr_key], super::AgentProvider::Codex);
        assert_eq!(
            d.session.as_ref().unwrap().session.provider,
            super::AgentProvider::Claude
        );
        v.current_pane().unwrap().state.clone()
    });
    t.click(cx, "Session actions");
    t.keys(cx, "enter escape");
    t.update(cx, |v, _, cx| {
        assert!(v.dialog.is_none());
        assert!(!terminal.read(cx).is_closed());
    });
    t.click(cx, "Session actions");
    t.click(cx, "Stop session");
    t.wait(cx, |v, cx| {
        v.dialog.is_none() && terminal.read(cx).is_closed()
    });
}

#[gpui_kit::test]
fn compact_theme_switch_and_local_weekly_report(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    cx.simulate_window_resize(t.window, size(px(960.), px(680.)));
    t.update(cx, |v, w, cx| {
        v.act(super::Intent::Theme(super::ThemeMode::Dark), w, cx)
    });
    t.draw(cx);
    t.update(cx, |v, _, cx| {
        assert_eq!(
            v.current_pane().unwrap().state.read(cx).colors(),
            &super::DARK.terminal()
        );
    });
    t.click(cx, "Week");
    t.wait(cx, |v, _| v.pending.is_empty());
    t.click(cx, "Write report");
    t.wait(cx, |v, _| v.snapshot.report.can_open);
    t.update(cx, |v, _, _| {
        assert!(
            t.client
                .saved_demo_report(&v.snapshot.week.iso_week)
                .is_some()
        )
    });
    t.click(cx, "Open report");
    t.wait(
        cx,
        |v, _| matches!(&v.dialog,Some(Dialog::Report(text)) if !text.is_empty()),
    );
}

#[gpui_kit::test]
fn finish_selector_stages_auto_and_requires_confirmation(cx: &mut TestAppContext) {
    use super::{AgentProvider, FinishMode, WorkflowKind};
    let t = TestInbox::new(cx);
    t.click(cx, "category-Waiting");
    t.click(cx, "acme/web-app#99");
    t.click(cx, "Auto");
    t.update(cx, |v, w, _| {
        assert!(w.try_find("workflow").is_none());
        assert!(v.dialog.is_none() && v.current().unwrap().session.is_none());
        assert_eq!(
            v.current().unwrap().next_launch.effective_finish,
            FinishMode::Hold
        );
    });
    t.keys(cx, "p 3");
    t.click(cx, "Start Defend");
    t.keys(cx, "enter");
    t.update(cx, |v, _, _| {
        assert!(matches!(&v.dialog, Some(Dialog::Launch(k, WorkflowKind::Defend, AgentProvider::Codex)) if k.number() == 99));
        assert!(v.current().unwrap().session.is_none());
    });
    t.click(cx, "Cancel");
    t.keys(cx, "enter");
    t.click(cx, "Start with Auto");
    t.wait(cx, |v, _| {
        v.current().unwrap().session.as_ref().is_some_and(|s| {
            s.session.finish_mode == FinishMode::Auto && s.session.provider == AgentProvider::Codex
        })
    });
    t.update(cx, |_, w, _| assert!(w.try_find("Start Defend").is_none()));
}

#[gpui_kit::test]
fn finish_follows_settings_until_overridden_for_the_current_pr(cx: &mut TestAppContext) {
    use super::{Binding, FinishMode, Intent, UserAction, WorkflowKind};
    let t = TestInbox::new(cx);
    t.click(cx, "acme/design-kit#64");
    t.update(cx, |v, w, cx| {
        let mut snapshot = (*v.snapshot).clone();
        let pr = snapshot
            .pr_details
            .get_mut(v.selected.as_ref().unwrap())
            .unwrap();
        pr.next_launch.effective_finish = FinishMode::Auto;
        v.receive(Arc::new(snapshot), w, cx);
        assert!(matches!(
            v.pr_action(Binding::Main),
            Intent::Show(Dialog::Launch(_, WorkflowKind::Fleche, _))
        ));
    });
    t.click(cx, "Ask first");
    t.update(cx, |v, w, cx| {
        let mut refreshed = (*v.snapshot).clone();
        refreshed.refresh.refreshing = !refreshed.refresh.refreshing;
        v.receive(Arc::new(refreshed), w, cx);
        assert!(matches!(
            v.pr_action(Binding::Main),
            Intent::Send(UserAction::StartWorkflow {
                finish_override: Some(FinishMode::Hold),
                ..
            })
        ));
    });
    t.keys(cx, "k j enter");
    t.update(cx, |v, _, _| {
        assert!(matches!(&v.dialog, Some(Dialog::Launch(k, WorkflowKind::Fleche, _)) if k.number() == 64));
        assert!(v.current().unwrap().session.is_none());
    });
}

#[gpui_kit::test]
fn reject_obsolete_or_unconfirmed_launches(cx: &mut TestAppContext) {
    use super::{Binding, FinishMode, Intent, WorkflowKind};
    let t = TestInbox::new(cx);
    t.click(cx, "acme/design-kit#64");
    t.update(cx, |v, w, cx| {
        let Intent::Send(hold) = v.pr_action(Binding::Main) else {
            panic!("expected hold");
        };
        let d = v.current().unwrap();
        let Intent::Send(auto) = decisions::launch(
            &d.pr_key,
            WorkflowKind::Fleche,
            Some(d.next_launch.provider),
            FinishMode::Auto,
        ) else {
            panic!("expected auto");
        };
        assert!(!v.can_submit(&auto));
        assert!(v.can_submit(&hold));
        v.act(Intent::Next, w, cx);
        assert!(!v.can_submit(&hold));
    });
}

#[gpui_kit::test]
fn bot_workflow_menu_resets_finish_without_launching(cx: &mut TestAppContext) {
    use super::FinishMode;
    let t = TestInbox::new(cx);
    t.click(cx, "acme/design-kit#64");
    t.click(cx, "Auto");
    t.click(cx, "workflow");
    t.keys(cx, "end enter");
    t.update(cx, |v, _, _| {
        assert!(v.dialog.is_none() && v.current().unwrap().session.is_none());
    });
    t.click(cx, "Start");
    t.wait(cx, |v, _| {
        v.current().unwrap().session.as_ref().is_some_and(|s| {
            s.session.role == riposte_core::agent::Role::Reviewer
                && s.session.finish_mode == FinishMode::Hold
        })
    });
}

#[gpui_kit::test]
fn keyboard_triage_and_workflow_labels(cx: &mut TestAppContext) {
    use super::{WorkflowKind::*, board::ownership};
    let t = TestInbox::new(cx);
    t.update(cx, |v, _, _| {
        let items = v.visible();
        for (i, (owner, kind)) in [("You", Defend), ("mina", Attack), ("Bot", Fleche)]
            .into_iter()
            .enumerate()
        {
            assert_eq!(ownership(items[i]), owner);
            assert_eq!(items[i].eligible_workflows.first(), Some(&kind));
        }
        assert_eq!(items[2].eligible_workflows, [Fleche, Attack]);
        assert!(
            items
                .iter()
                .filter(|i| i.group == AttentionGroup::DoneToday)
                .all(|i| i.eligible_workflows.is_empty())
        );
    });
    t.keys(cx, "a");
    t.update(cx, |v, _, _| {
        assert!(
            v.notifications
                .latest_entry()
                .is_some_and(|e| e.body.starts_with("Attack is for"))
        );
    });
    t.keys(cx, "escape tab");
    t.update(cx, |v, _, _| assert_eq!(v.team.as_deref(), Some("WEB")));
    t.keys(cx, "shift-tab 2");
    t.update(cx, |v, _, _| assert_eq!(v.team.as_deref(), Some("API")));
    t.keys(cx, "0 k j");
    t.update(cx, |v, _, _| {
        assert_eq!(v.selected.as_ref().unwrap().number(), 121)
    });
    t.keys(cx, "j p 3");
    t.update(cx, |v, _, _| {
        assert_eq!(
            v.overrides[v.selected.as_ref().unwrap()],
            super::AgentProvider::Codex
        )
    });
    t.keys(cx, "shift-f enter");
    t.update(cx, |v, _, _| {
        assert!(matches!(
            v.dialog,
            Some(Dialog::Launch(_, Fleche, super::AgentProvider::Codex))
        ));
        assert!(v.current().unwrap().session.is_none());
    });
    t.keys(cx, "escape");
    t.click(cx, "Auto");
    t.keys(cx, "f");
    t.wait(cx, |v, _| {
        v.current().unwrap().session.as_ref().is_some_and(|s| {
            s.session.role == riposte_core::agent::Role::Lander
                && s.session.finish_mode == super::FinishMode::Hold
        })
    });
    t.keys(cx, "x enter");
    t.update(cx, |v, _, _| {
        assert!(matches!(v.dialog, Some(Dialog::Session(_))))
    });
    t.keys(cx, "y");
    t.wait(cx, |v, _| v.dialog.is_none() && v.current_pane().is_none());
}

#[gpui_kit::test]
fn keyboard_search_and_editors_keep_letters_and_numbers(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.keys(cx, "/ down");
    t.update(cx, |v, w, cx| {
        assert_eq!(v.selected.as_ref().unwrap().number(), 121);
        assert!(v.search.focus_handle(cx).is_focused(w));
    });
    cx.simulate_input(t.window, "adf12");
    t.keys(cx, "escape");
    t.update(cx, |v, _, _| {
        assert_eq!(v.selected.as_ref().unwrap().number(), 95);
        assert!(v.query.is_empty());
    });
    t.keys(cx, "j enter r");
    t.keys(cx, "a d f 1 q y");
    t.update(cx, |v, _, cx| {
        assert!(matches!(v.dialog, Some(Dialog::Ask(..))));
        assert_eq!(v.draft.read(cx).value().as_ref(), "adf1qy");
    });
    t.keys(cx, "escape");
    t.update(cx, |v, _, _| {
        assert!(matches!(v.dialog, Some(Dialog::Ask(..))))
    });
    t.keys(cx, "1");
    t.wait(cx, |v, _| {
        v.dialog.is_none()
            && v.snapshot
                .pr_details
                .values()
                .all(|d| d.pr_key.number() != 121 || d.open_question.is_none())
    });
}

#[gpui_kit::test]
fn keyboard_decisions_configuration_and_week(cx: &mut TestAppContext) {
    use riposte_app::config::{KeyAction as K, KeyCode, Keymap};
    let t = TestInbox::new(cx);
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.config.keymap = Keymap::from_overrides(
            &[(K::GoAhead, (vec![KeyCode::Char('b')], 1))].into(),
            std::path::Path::new("config.toml"),
        )
        .unwrap();
        v.receive(Arc::new(s), w, cx);
        assert_eq!(v.hint(K::GoAhead), "b");
    });
    t.keys(cx, "g");
    t.update(cx, |v, _, _| assert!(v.dialog.is_none()));
    t.keys(cx, "b enter");
    t.update(cx, |v, _, _| {
        assert!(matches!(v.dialog, Some(Dialog::Hold { .. })))
    });
    t.keys(cx, "y");
    t.wait(cx, |v, _| {
        v.dialog.is_none() && v.current().unwrap().open_hold.is_none()
    });
    t.keys(cx, "w left");
    t.wait(cx, |v, _| v.week && v.snapshot.week.has_next_week);
    t.keys(cx, "right");
    t.wait(cx, |v, _| v.week && !v.snapshot.week.has_next_week);
    t.keys(cx, "shift-/");
    t.update(cx, |v, _, _| assert!(v.dialog == Some(Dialog::Help)));
    t.keys(cx, "pagedown escape w q enter");
    t.update(cx, |v, _, _| {
        assert!(!v.week && v.dialog == Some(Dialog::Quit))
    });
}

#[gpui_kit::test]
fn keyboard_notices_and_note(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.client.set_auto_exposure(Some(AutoExposureSnapshot {
        exposure_id: 51,
        newly_exposed_teams: vec!["WEB".to_owned()],
        newly_exposed_repos: vec![],
    }));
    t.wait(cx, |v, _| v.snapshot.config.auto_exposure.is_some());
    t.keys(cx, "shift-1");
    t.update(cx, |v, _, _| assert!(v.dialog == Some(Dialog::Notices)));
    t.keys(cx, "y");
    t.wait(cx, |v, _| {
        v.dialog.is_none() && v.snapshot.config.auto_exposure.is_none()
    });
    t.keys(cx, "n r");
    cx.simulate_input(t.window, "Wait for Mina");
    t.keys(cx, "enter");
    t.wait(cx, |v, _| {
        v.dialog.is_none() && v.current().unwrap().open_hold.is_none()
    });
}

#[gpui_kit::test]
fn keyboard_palette_and_workflow_search(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.keys(cx, "/");
    cx.simulate_input(t.window, "mine");
    t.keys(cx, "enter");
    t.update(cx, |v, _, _| {
        assert!(!v.visible().is_empty());
        assert!(
            v.visible()
                .iter()
                .all(|i| i.role == riposte_core::agent::Role::Author)
        );
    });
    t.keys(cx, "escape /");
    cx.simulate_input(t.window, "fleche");
    t.keys(cx, "enter");
    t.update(cx, |v, _, _| assert_eq!(v.item().unwrap().key.number(), 64));
    let commands = if cfg!(target_os = "macos") {
        "cmd-k"
    } else {
        "ctrl-k"
    };
    t.keys(cx, commands);
    cx.simulate_input(t.window, "fleche");
    t.keys(cx, "down enter");
    t.update(cx, |v, _, _| {
        assert!(matches!(
            v.dialog,
            Some(Dialog::Launch(_, super::WorkflowKind::Fleche, _))
        ))
    });
    t.keys(cx, "escape");
    t.keys(cx, commands);
    t.keys(cx, "up");
    t.update(cx, |v, _, cx| {
        assert_eq!(v.highlight + 1, v.choices(cx).len());
        assert!(v.command_scroll.offset().y < px(0.));
    });
    t.keys(cx, "escape shift-/ pagedown");
    t.update(cx, |v, _, _| assert!(v.dialog_scroll.offset().y < px(0.)));
}

fn move_pr(
    v: &mut Inbox,
    w: &mut Window,
    cx: &mut Context<Inbox>,
    number: u64,
    group: AttentionGroup,
) {
    let mut fresh = (*v.snapshot).clone();
    let items = &mut fresh.board.items;
    let index = items.iter().position(|i| i.key.number() == number).unwrap();
    let mut item = items.remove(index);
    item.group = group;
    items.push(item);
    items.sort_by_key(|i| i.group);
    v.receive(Arc::new(fresh), w, cx);
}

#[gpui_kit::test]
fn refresh_follows_the_selected_pr_across_queues_and_past_the_done_limit(cx: &mut TestAppContext) {
    use AttentionGroup::*;
    let t = TestInbox::new(cx);
    t.keys(cx, "space");
    t.update(cx, |v, w, cx| {
        let key = v.selected.clone().unwrap();
        v.folded.insert(WithAgent);
        v.all_history = true;
        for group in [WithAgent, Waiting, NeedsYou, DoneToday] {
            move_pr(v, w, cx, key.number(), group);
            assert_eq!(v.category, Some(group));
            assert_eq!(v.current().unwrap().pr_key, key);
            assert!(v.visible().iter().any(|i| i.key == key));
            assert!(v.details_focus && v.all_history && v.focus.is_focused(w));
        }
        assert!(v.show_done);
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        let row = w.find("acme/web-app#95").bounds();
        assert!(row.bottom() <= v.list_scroll.bounds().bottom());
    });
}

#[gpui_kit::test]
fn alert_for_the_pr_followed_in_the_same_refresh_is_already_read(cx: &mut TestAppContext) {
    use riposte_app::backend::AlertFeedItem;
    use riposte_core::alert::AlertEvent;

    let t = TestInbox::new(cx);
    t.update(cx, |v, w, cx| {
        w.activate_window();
        v.window_active
            .store(true, std::sync::atomic::Ordering::Release);
        let key = v.selected.clone().unwrap();
        move_pr(v, w, cx, key.number(), AttentionGroup::WithAgent);
        let mut s = (*v.snapshot).clone();
        let item = s.board.items.iter_mut().find(|i| i.key == key).unwrap();
        item.group = AttentionGroup::NeedsYou;
        s.board.items.sort_by_key(|i| i.group);
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 1,
            batch_id: 1,
            event: AlertEvent::new_pr(key.clone(), "Add search", "Needs review", s.captured_at),
            recorded_at: s.captured_at,
        });
        v.receive(Arc::new(s), w, cx);
        assert_eq!(v.category, Some(AttentionGroup::NeedsYou));
        assert_eq!(v.selected.as_ref(), Some(&key));
        let entry = v.notifications.latest_entry().unwrap();
        assert_eq!(entry.pr_key.as_ref(), Some(&key));
        assert!(!entry.unread && !entry.toast_visible);
    });
}

#[gpui_kit::test]
fn refresh_respects_all_prs_search_and_unselected_queues(cx: &mut TestAppContext) {
    use AttentionGroup::*;
    let t = TestInbox::new(cx);
    t.click(cx, "category-All PRs");
    t.update(cx, |v, w, cx| {
        v.act(super::Intent::Fold(Waiting, true), w, cx);
        move_pr(v, w, cx, 95, Waiting);
        assert_eq!(v.category, None);
        assert_eq!(v.item().unwrap().key.number(), 95);
        assert!(!v.folded.contains(&Waiting));
    });
    t.click(cx, "category-Delegated");
    t.click(cx, "team-API");
    t.click(cx, "fold-Delegated");
    t.update(cx, |v, w, cx| {
        assert!(v.selected.is_none());
        move_pr(v, w, cx, 118, NeedsYou);
        assert_eq!(v.category, Some(WithAgent));
        assert!(v.selected.is_none());
    });
    t.keys(cx, "/");
    cx.simulate_input(t.window, "webhook");
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        move_pr(v, w, cx, 118, WithAgent);
        assert_eq!(v.item().unwrap().key.number(), 118);
        assert!(v.folded.contains(&WithAgent));
        assert_eq!(v.team.as_deref(), Some("API"));
        assert_eq!(v.query, "webhook");
        assert!(v.search.focus_handle(cx).is_focused(w));
    });
    t.keys(cx, "escape");
    t.update(cx, |v, _, _| assert!(v.selected.is_none()));
}

#[gpui_kit::test]
fn queues_fold_search_and_reveal(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.update(cx, |v, _, _| {
        assert_eq!(v.category, Some(AttentionGroup::NeedsYou));
        assert_eq!(v.visible().len(), 3);
    });
    t.keys(cx, "alt-down 2");
    t.update(cx, |v, _, _| {
        assert_eq!(v.category, Some(AttentionGroup::WithAgent));
        assert_eq!(v.visible().len(), 1);
        assert_eq!(v.item().unwrap().key.number(), 118);
    });
    t.keys(cx, "alt-left");
    t.update(cx, |v, _, _| assert!(v.selected.is_none()));
    t.keys(cx, "/");
    cx.simulate_input(t.window, "webhook");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert_eq!(v.item().unwrap().key.number(), 118)
    });
    t.click(cx, "clear-search");
    t.update(cx, |v, _, _| {
        assert!(v.query.is_empty());
        assert!(v.visible().is_empty());
    });
    t.keys(cx, "alt-right 0");
    t.click(cx, "category-All PRs");
    t.click(cx, "fold-Needs you");
    t.update(cx, |v, _, _| {
        assert!(
            v.visible()
                .iter()
                .all(|i| i.group != AttentionGroup::NeedsYou)
        );
        assert_eq!(v.visible().len(), 9);
    });
    t.keys(cx, "alt-right");
    t.update(cx, |v, _, _| assert_eq!(v.visible().len(), 12));
    t.click(cx, "category-Done today");
    t.click(cx, "Show all");
    t.update(cx, |v, _, _| assert_eq!(v.visible().len(), 6));
    t.click(cx, "fold-Done today");
    t.click(cx, "session-acme/web-app#95");
    t.update(cx, |v, _, _| {
        assert_eq!(v.category, Some(AttentionGroup::NeedsYou));
        assert_eq!(v.item().unwrap().key.number(), 95);
        assert!(v.folded.contains(&AttentionGroup::DoneToday));
    });
}

#[gpui_kit::test]
fn settings_shortcuts_and_validation(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    let mac = cfg!(target_os = "macos");
    let save = if mac { "cmd-s" } else { "ctrl-s" };
    t.keys(cx, if mac { "cmd-," } else { "ctrl-," });
    t.wait(cx, |v, _| v.settings.is_some());
    t.keys(cx, "tab space");
    t.keys(cx, save);
    t.wait(cx, |v, _| v.settings.is_none() && !v.snapshot.config.motion);
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.click(cx, "settings-config.toml");
    t.keys(cx, if mac { "cmd-a" } else { "ctrl-a" });
    cx.simulate_input(t.window, "a d f q 1");
    t.keys(cx, save);
    t.update(cx, |v, _, _| {
        assert!(v.settings.is_some());
        assert!(v.dialog == Some(Dialog::Settings));
        assert_eq!(v.item().unwrap().key.number(), 95);
        assert!(!v.snapshot.config.motion);
    });
    t.keys(cx, if mac { "cmd-a" } else { "ctrl-a" });
    cx.simulate_input(t.window, "owners = [\"acme\"]\n[look]\nmotion = true\n");
    t.keys(cx, save);
    t.wait(cx, |v, _| v.settings.is_none() && v.snapshot.config.motion);
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.click(cx, "toggle-motion");
    t.keys(cx, "escape");
    t.update(cx, |v, _, _| {
        assert!(v.dialog.is_none() && v.snapshot.config.motion)
    });
}

#[gpui_kit::test]
fn delegated_search_finds_watching_agents(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "category-Delegated");
    t.update(cx, |v, _, _| {
        assert_eq!(v.visible().len(), 2);
        v.query = "delegated grok watching".into();
        let rows = v.visible();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key.number(), 98);
    });
}

fn assert_action_row(w: &Window, ids: &[&'static str]) {
    let top = w.find(ids[0]).bounds().origin.y;
    for &id in ids {
        let bounds = w.find(id).bounds();
        assert_eq!(bounds.size.height, px(32.), "height of {id}");
        assert_eq!(bounds.origin.y, top, "alignment of {id} with {}", ids[0]);
    }
}

#[gpui_kit::test]
fn adjacent_controls_align_across_inbox_and_dialogs(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.update(cx, |_, w, _| {
        assert_action_row(w, &["Review approval & merge…", "Not yet"]);
        assert_action_row(
            w,
            &[
                "view-switcher",
                "Commands",
                "Refresh",
                "Notifications",
                "Keyboard shortcuts",
                "Settings",
            ],
        );
        assert_action_row(w, &["Open in browser", "Pick agent", "Session actions"]);
        assert_action_row(w, &["fold-Needs you", "Next ↓"]);
        assert_action_row(w, &["Focus", "Expand", "Hide ↓"]);
    });
    cx.update_window(t.window, |_, w, cx| w.hover("Not yet", cx))
        .unwrap();
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert_action_row(w, &["Review approval & merge…", "Not yet"])
    });
    t.keys(cx, "j enter r");
    cx.simulate_input(t.window, "Please include both");
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert_action_row(w, &["Let Antigravity decide", "Send reply"])
    });
    t.keys(cx, "escape escape j");
    t.update(cx, |_, w, _| {
        assert_action_row(w, &["workflow", "finish-selector", "Start"])
    });
    t.click(cx, "category-Waiting");
    t.update(cx, |_, w, _| {
        assert_action_row(w, &["finish-selector", "Start Defend"])
    });
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.update(cx, |_, w, _| {
        assert_action_row(w, &["Cancel", "Save changes"])
    });
    t.click(cx, "toggle-motion");
    t.update(cx, |_, w, _| {
        assert_action_row(w, &["Cancel", "Save changes"])
    });
}

#[gpui_kit::test]
fn readiness_icons_align_with_first_line_of_text(cx: &mut TestAppContext) {
    use riposte_core::pull::{
        PendingReviewer, PendingReviewsCompleteness, PendingReviewsSummary, ReadinessItem,
        ReadinessKind, ReadinessState,
    };

    let t = TestInbox::new(cx);
    let line = super::style::line_height(13.);
    let assert_aligned = |w: &Window, count: usize| {
        for index in 0..count {
            let icon = w.find(format!("readiness-icon-{index}")).bounds();
            let text = w.find(format!("readiness-label-{index}")).bounds();
            assert_eq!(icon.size, size(px(15.), px(15.)), "icon {index} size");
            assert_eq!(
                icon.origin.y + icon.size.height / 2.,
                text.origin.y + line / 2.,
                "icon {index} vertical center against first line"
            );
            assert_eq!(
                text.origin.x - (icon.origin.x + icon.size.width),
                px(8.),
                "icon {index} horizontal gap"
            );
        }
        for pair in (0..count).step_by(2) {
            if pair + 1 < count {
                let left_icon = w.find(format!("readiness-icon-{pair}")).bounds();
                let right_icon = w.find(format!("readiness-icon-{}", pair + 1)).bounds();
                let left_text = w.find(format!("readiness-label-{pair}")).bounds();
                let right_text = w.find(format!("readiness-label-{}", pair + 1)).bounds();
                assert_eq!(left_icon.origin.y, right_icon.origin.y);
                assert_eq!(left_text.origin.y, right_text.origin.y);
            }
        }
    };

    // 1. Single-line readiness entries paired with pending reviews.
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        let selected = v.selected.clone().unwrap();
        let item = s
            .board
            .items
            .iter_mut()
            .find(|i| i.key == selected)
            .unwrap();
        item.readiness = vec![
            ReadinessItem::new(
                ReadinessKind::Checks,
                ReadinessState::Pass,
                "No required checks",
            ),
            ReadinessItem::new(
                ReadinessKind::Approvals,
                ReadinessState::Pending,
                "No approvals yet",
            ),
            ReadinessItem::new(
                ReadinessKind::Mergeability,
                ReadinessState::Pass,
                "No merge conflicts",
            ),
        ];
        item.pending_reviews = PendingReviewsSummary {
            reviewers: vec![PendingReviewer::Direct {
                login: "mina".to_owned(),
                is_viewer: true,
            }],
            completeness: PendingReviewsCompleteness::Complete,
        };
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert_aligned(w, 4);
        for index in 0..4 {
            assert_eq!(
                w.find(format!("readiness-label-{index}"))
                    .bounds()
                    .size
                    .height,
                line
            );
        }
    });

    // 2. Wrapped multi-line readiness and pending review entries stay anchored to line 1.
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        let selected = v.selected.clone().unwrap();
        let item = s
            .board
            .items
            .iter_mut()
            .find(|i| i.key == selected)
            .unwrap();
        item.readiness[0] = ReadinessItem::new(
            ReadinessKind::Checks,
            ReadinessState::Fail,
            "Required integration checks failed across multiple matrix jobs in acme/web-app",
        );
        item.pending_reviews = PendingReviewsSummary {
            reviewers: vec![
                PendingReviewer::Direct {
                    login: "mina".to_owned(),
                    is_viewer: false,
                },
                PendingReviewer::Direct {
                    login: "jonas".to_owned(),
                    is_viewer: false,
                },
                PendingReviewer::Direct {
                    login: "aiko".to_owned(),
                    is_viewer: false,
                },
                PendingReviewer::Team {
                    slug: "web".to_owned(),
                },
            ],
            completeness: PendingReviewsCompleteness::Complete,
        };
        v.receive(Arc::new(s), w, cx);
    });
    cx.simulate_window_resize(t.window, size(px(900.), px(800.)));
    t.draw(cx);
    t.update(cx, |_, w, _| {
        let b0 = w.find("readiness-label-0").bounds();
        let b3 = w.find("readiness-label-3").bounds();
        assert!(b0.size.height > line, "b0={b0:?} line={line:?}");
        assert!(b3.size.height > line, "b3={b3:?} line={line:?}");
        assert_aligned(w, 4);
    });
}

#[gpui_kit::test]
fn selection_keeps_inbox_geometry(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "category-All PRs");
    let bounds = |cx: &mut TestAppContext| {
        t.update(cx, |_, w, _| {
            [
                "acme/web-app#95",
                "acme/api#121",
                "acme/design-kit#64",
                "fold-Delegated",
            ]
            .map(|id| w.find(id).bounds())
        })
    };
    let initial = bounds(cx);
    cx.update_window(t.window, |_, w, cx| w.hover("acme/api#121", cx))
        .unwrap();
    assert_eq!(bounds(cx), initial);
    t.click(cx, "acme/api#121");
    assert_eq!(bounds(cx), initial);
    t.keys(cx, "j");
    assert_eq!(bounds(cx), initial);
    t.keys(cx, "k k");
    assert_eq!(bounds(cx), initial);
}

#[gpui_kit::test]
fn dividers_only_separate_unselected_neighbors(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "category-All PRs");
    let dividers = |cx: &mut TestAppContext| {
        t.update(cx, |_, w, _| {
            ["acme/web-app#95", "acme/api#121", "acme/design-kit#64"]
                .map(|id| w.within(id).try_find("pr-divider").is_some())
        })
    };
    assert_eq!(dividers(cx), [false, true, false]);
    t.click(cx, "acme/api#121");
    assert_eq!(dividers(cx), [false, false, false]);
    t.keys(cx, "j");
    assert_eq!(dividers(cx), [true, false, false]);
    t.keys(cx, "j");
    assert_eq!(dividers(cx), [true, true, false]);
}

#[gpui_kit::test]
fn terminal_divider_tracks_pointer_displacement(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    let initial = t.update(cx, |_, w, _| w.find("terminal-divider").bounds());
    assert_eq!(initial.size.height, px(8.));
    cx.update_window(t.window, |_, w, cx| {
        let start = initial.center();
        let mut end = start;
        end.y -= px(27.);
        w.drag(start, end, cx);
    })
    .unwrap();
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(v.resize_start.is_none());
        assert_eq!(
            w.find("terminal-divider").bounds().origin.y,
            initial.origin.y - px(27.)
        );
    });
}

#[test]
fn cli_args_support_version_and_help() {
    use super::{CliOutcome, ThemeMode, parse_args};
    let version = parse_args(["--version".to_owned()]).unwrap();
    assert_eq!(
        version,
        CliOutcome::Print(format!("riposte-gui {}\n", env!("CARGO_PKG_VERSION")))
    );
    assert_eq!(parse_args(["-V".to_owned()]).unwrap(), version);
    let CliOutcome::Print(help) = parse_args(["--help".to_owned()]).unwrap() else {
        panic!("expected help output");
    };
    assert!(help.contains("--demo") && help.contains("--version"));
    let CliOutcome::Run { demo, mode, .. } =
        parse_args(["--demo".to_owned(), "--dark".to_owned()]).unwrap()
    else {
        panic!("expected run outcome");
    };
    assert!(demo && mode == ThemeMode::Dark);
    assert!(parse_args(["--unknown".to_owned()]).is_err());
}

#[test]
fn terminal_notifications_are_sanitized_and_bounded() {
    use super::terminal::{ParsedTerminalNotification, parse_terminal_notification};
    let pr = super::PrKey::parse("acme/api#378").unwrap();
    assert_eq!(
        parse_terminal_notification("Claude", Some(&pr), "", "   "),
        None
    );
    assert_eq!(
        parse_terminal_notification("Claude", Some(&pr), "Done\x1b[31m", "Ready\nfor review"),
        Some(ParsedTerminalNotification {
            title: "Claude · Done".to_owned(),
            body: "Ready for review".to_owned(),
        })
    );
    assert_eq!(
        parse_terminal_notification("Codex", Some(&pr), "Same", "Same"),
        Some(ParsedTerminalNotification {
            title: "Codex".to_owned(),
            body: "Same".to_owned(),
        })
    );
    // Duplicate provider name, colon prefixes, uppercase /FLÈCHE, and slash-command PR prefixes
    // are cleaned without dropping meaningful payloads.
    assert_eq!(
        parse_terminal_notification(
            "Claude",
            Some(&pr),
            "Claude Code · /defend acme/api#378",
            "Checks passed and #378 is ready to merge."
        ),
        Some(ParsedTerminalNotification {
            title: "Claude".to_owned(),
            body: "Checks passed and #378 is ready to merge.".to_owned(),
        })
    );
    assert_eq!(
        parse_terminal_notification("Claude", Some(&pr), "/defend: Ready to merge", ""),
        Some(ParsedTerminalNotification {
            title: "Claude".to_owned(),
            body: "Ready to merge".to_owned(),
        })
    );
    assert_eq!(
        parse_terminal_notification("Claude", Some(&pr), "/FLÈCHE acme/api#378", "Updated deps"),
        Some(ParsedTerminalNotification {
            title: "Claude".to_owned(),
            body: "Updated deps".to_owned(),
        })
    );
    assert_eq!(
        parse_terminal_notification(
            "Claude",
            Some(&pr),
            "/riposte-gui build failed",
            "Check cargo clippy"
        ),
        Some(ParsedTerminalNotification {
            title: "Claude · /riposte-gui build failed".to_owned(),
            body: "Check cargo clippy".to_owned(),
        })
    );
    assert_eq!(
        parse_terminal_notification("Claude", Some(&pr), "", "Claude Code: Waiting for approval"),
        Some(ParsedTerminalNotification {
            title: "Claude".to_owned(),
            body: "Waiting for approval".to_owned(),
        })
    );
    let long = "x".repeat(400);
    let bounded = parse_terminal_notification("Claude", Some(&pr), "", &long).unwrap();
    assert_eq!(bounded.title, "Claude");
    assert!(bounded.body.ends_with('…') && bounded.body.chars().count() == 320);
}

#[gpui_kit::test]
fn exited_pane_can_be_dismissed_and_external_sessions_do_not_trigger_quit_guard(
    cx: &mut TestAppContext,
) {
    let t = TestInbox::new(cx);
    let (target, terminal) = t.update(cx, |v, _, _| {
        let session = v.current().unwrap().session.as_ref().unwrap();
        (
            super::SessionTarget {
                pr_key: session.session.pr_key.clone(),
                session_id: session.session.session_id.clone(),
            },
            v.current_pane().unwrap().state.clone(),
        )
    });
    t.update(cx, |v, w, cx| {
        v.exited(&target, w, cx);
    });
    t.wait(cx, |v, _| v.pending.is_empty());
    t.update(cx, |v, w, cx| {
        assert!(v.current_pane().is_some_and(|p| p.ended));
        assert!(w.try_find("Close").is_some());
        // Other demo PRs still have active sessions in snapshot.pr_details,
        // representing external hosts when no embedded pane is alive.
        assert!(
            v.snapshot
                .pr_details
                .values()
                .any(|d| d.session.as_ref().is_some_and(|s| !s.session.stopped))
        );
        assert!(!v.needs_guard(cx));
    });
    t.click(cx, "Close");
    t.update(cx, |v, _, cx| {
        assert!(v.current_pane().is_none());
        assert!(terminal.read(cx).is_closed());
    });
}

#[gpui_kit::test]
fn stop_session_closes_owned_pane_immediately(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    let (target, terminal) = t.update(cx, |v, _, _| {
        let session = v.current().unwrap().session.as_ref().unwrap();
        (
            super::SessionTarget {
                pr_key: session.session.pr_key.clone(),
                session_id: session.session.session_id.clone(),
            },
            v.current_pane().unwrap().state.clone(),
        )
    });
    t.click(cx, "Session actions");
    t.update(cx, |v, w, cx| {
        v.act(
            super::Intent::Send(super::UserAction::StopSession { target }),
            w,
            cx,
        );
        assert!(v.current_pane().is_none());
        assert!(terminal.read(cx).is_closed());
    });
    t.wait(cx, |v, _| v.pending.is_empty());
}

#[gpui_kit::test]
fn confirm_shortcut_explains_when_plan_is_not_scrolled_to_bottom(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    cx.simulate_window_resize(t.window, size(px(960.), px(680.)));
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        let detail = s.pr_details.get_mut(v.selected.as_ref().unwrap()).unwrap();
        detail.session.as_mut().unwrap().session.provider = super::AgentProvider::Antigravity;
        let hold = detail.open_hold.as_mut().unwrap();
        let plan = hold.merge_plan.as_mut().unwrap();
        plan.method = riposte_core::agent::MergeMethod::Rebase;
        plan.base_branch = "release/東京/weekly-2026-12-29-candidate".into();
        hold.review_lines = (1..=40)
            .map(|i| format!("Line {i}: verify idempotent handling"))
            .collect();
        v.receive(Arc::new(s), w, cx);
    });
    t.click(cx, "Review approval & merge…");
    t.keys(cx, "y");
    t.update(cx, |v, w, _| {
        assert!(matches!(v.dialog, Some(Dialog::Hold { defer: false, .. })));
        assert!(v.current().unwrap().open_hold.is_some());
        assert!(
            v.dialog_feedback
                .as_deref()
                .is_some_and(|m| m.contains("Scroll to the bottom"))
        );
        let heading = w.find("dialog-heading");
        assert_eq!(
            heading.label(),
            Some("Let Antigravity approve, then rebase and merge into release/東京/weekly-2026-12-29-…?")
        );
        assert_eq!(
            w.find("hold-target").label(),
            Some("Target · release/東京/weekly-2026-12-29-candidate")
        );
        let header = heading.bounds();
        let feedback = w.find("dialog-inline-feedback").bounds();
        let content = v.dialog_scroll.bounds();
        let card = w.find("dialog-card").bounds();
        let close = w.find("dialog-close");
        let close_bounds = close.bounds();
        assert!(header.size.height > px(32.));
        assert_eq!(close.role(), Some(gpui_kit::Role::Button));
        assert_eq!(close.label(), Some("Close"));
        assert_eq!(close_bounds.size, size(px(32.), px(32.)));
        assert_eq!(header.origin.y, close_bounds.origin.y);
        assert!(header.bottom() <= feedback.origin.y);
        assert!(feedback.bottom() <= content.origin.y);
        assert!(content.bottom() <= card.bottom() - px(22.));
        assert!(v.dialog_scroll.max_offset().y > px(0.));
        v.dialog_scroll.scroll_to_bottom();
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert_action_row(w, &["Cancel", "Confirm approval & merge"]);
        let confirm = w.find("Confirm approval & merge").bounds();
        let content = v.dialog_scroll.bounds();
        assert!(confirm.origin.y >= content.origin.y && confirm.bottom() <= content.bottom());
    });
}

#[gpui_kit::test]
fn terminal_notification_surfaces_without_stealing_focus(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    let target = t.update(cx, |v, _, _| {
        let session = v.current().unwrap().session.as_ref().unwrap();
        super::SessionTarget {
            pr_key: session.session.pr_key.clone(),
            session_id: session.session.session_id.clone(),
        }
    });
    t.update(cx, |v, w, cx| {
        w.activate_window();
        v.window_active
            .store(true, std::sync::atomic::Ordering::Release);
        assert!(v.focus.is_focused(w));
        v.terminal_notification(&target, "Build", "Tests passed\x1b[0m", w, cx);
        assert!(v.focus.is_focused(w));
        let entry = v
            .notifications
            .latest_entry()
            .expect("terminal notification entry");
        assert_eq!(entry.title, "Claude · Build");
        assert_eq!(entry.body, "Tests passed");
        let text = entry.display_text();
        assert_eq!(text.headline, "Build");
        assert_eq!(text.provider, Some("Claude"));
        assert_eq!(text.detail, "Tests passed");
        assert!(entry.toast_visible);
        assert_eq!(v.notifications.unread_count(), 1);
    });
}

#[test]
fn desktop_path_deduplicates_and_resolves_executables() {
    use super::env::{
        DesktopAgentEnvProbe, augment_spec, build_desktop_path, resolve_program_on_path,
    };
    use riposte_app::{agent::AgentEnvProbe, program::ProgramSpec};
    use std::ffi::OsStr;

    let root = std::env::temp_dir().join(format!("riposte-gui-env-test-{}", std::process::id()));
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let tool_path = bin_dir.join("demo-tool");
    std::fs::write(&tool_path, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let built = build_desktop_path(
        Some(OsStr::new("/usr/bin:/bin")),
        [bin_dir.clone(), std::path::PathBuf::from("/usr/bin")],
    );
    let dirs: Vec<_> = std::env::split_paths(&built).collect();
    assert_eq!(
        dirs,
        vec![
            std::path::PathBuf::from("/usr/bin"),
            std::path::PathBuf::from("/bin"),
            bin_dir.clone(),
        ]
    );
    assert_eq!(
        resolve_program_on_path("demo-tool", &built),
        tool_path.to_string_lossy()
    );
    assert_eq!(resolve_program_on_path("/abs/tool", &built), "/abs/tool");

    let spec = augment_spec(ProgramSpec::new("demo-tool"), &built);
    assert_eq!(spec.program, tool_path.to_string_lossy());
    assert!(
        spec.env_overrides
            .iter()
            .any(|(k, v)| k == "PATH" && v == &built.to_string_lossy())
    );

    let probe = DesktopAgentEnvProbe::new(Arc::new(built));
    assert!(probe.has_binary_on_path("demo-tool"));
    assert!(!probe.has_binary_on_path("missing-riposte-tool"));

    std::fs::remove_dir_all(&root).unwrap();
}

#[gpui_kit::test]
fn startup_recovery_screen_can_enter_demo_mode_and_menu_quit_respects_guard(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        initialize(cx);
        super::register_menus(cx);
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let handle = runtime.handle().clone();
    let mut shell = None;
    let window = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let s = cx.new(|cx| {
            super::AppShell::new(
                Err(super::StartupFailure::MissingConfig(
                    "config.toml not found".into(),
                )),
                None,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
                handle.clone(),
                w,
                cx,
            )
        });
        shell = Some(s.clone());
        gpui_kit::base::Root::new(s, w, cx)
    });
    let shell = shell.unwrap();
    let draw = |cx: &mut TestAppContext| {
        for _ in 0..3 {
            runtime.block_on(tokio::task::yield_now());
            cx.run_until_parked();
            cx.update_window(window.into(), |_, w, cx| w.render_frame(cx))
                .unwrap();
        }
    };
    draw(cx);
    cx.update_window(window.into(), |_, w, _| {
        assert_action_row(w, &["Run setup", "Retry", "Try demo mode", "Quit"]);
        assert!(w.try_find("Copy command").is_some());
    })
    .unwrap();
    cx.update_window(window.into(), |_, w, cx| w.click("Try demo mode", cx))
        .unwrap();
    draw(cx);
    cx.update_window(window.into(), |_, w, cx| {
        shell.update(cx, |s, cx| s.menu_intent(super::Intent::Quit, w, cx));
    })
    .unwrap();
    draw(cx);
    let dialog_open = shell.read_with(cx, |s, cx| match &s.state {
        super::ShellState::Ready { inbox, .. } => inbox.read(cx).dialog == Some(Dialog::Quit),
        super::ShellState::Loading | super::ShellState::Startup { .. } => false,
    });
    assert!(
        dialog_open,
        "Menu Quit must open Quit guard when an embedded pane is live"
    );
}

#[test]
fn bundled_cli_directory_prepends_ahead_of_inherited_path() {
    use super::env::{
        build_desktop_path_with_prefix, bundled_cli_dir_for_exe, resolve_riposte_cli,
    };
    use std::ffi::OsStr;

    let root = std::env::temp_dir().join(format!("riposte-bundled-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let make_exec = |path: &std::path::Path| {
        std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    };

    let global_dir = root.join("global");
    std::fs::create_dir_all(&global_dir).unwrap();
    make_exec(&global_dir.join("riposte"));

    // 1. macOS .app bundle: Contents/MacOS/Riposte must not self-match on case-insensitive APFS
    //    and must resolve its companion CLI from Contents/Helpers/riposte.
    let macos_dir = root.join("Riposte.app/Contents/MacOS");
    let helpers_dir = root.join("Riposte.app/Contents/Helpers");
    std::fs::create_dir_all(&macos_dir).unwrap();
    let macos_gui = macos_dir.join("Riposte");
    make_exec(&macos_gui);
    assert_eq!(bundled_cli_dir_for_exe(Some(&macos_gui)), None);

    std::fs::create_dir_all(&helpers_dir).unwrap();
    let macos_cli = helpers_dir.join("riposte");
    make_exec(&macos_cli);
    let macos_prefix = bundled_cli_dir_for_exe(Some(&macos_gui));
    assert_eq!(macos_prefix.as_deref(), Some(helpers_dir.as_path()));
    let macos_path = build_desktop_path_with_prefix(
        macos_prefix,
        Some(OsStr::new(global_dir.to_string_lossy().as_ref())),
        [],
    );
    assert_eq!(
        resolve_riposte_cli(&macos_path).as_deref(),
        Some(macos_cli.to_string_lossy().as_ref())
    );

    // 2. Flat Linux/Windows bundle: sibling riposte beside riposte-gui.
    let flat_dir = root.join("usr/lib/riposte");
    std::fs::create_dir_all(&flat_dir).unwrap();
    let flat_gui = flat_dir.join("riposte-gui");
    let flat_cli = flat_dir.join("riposte");
    make_exec(&flat_gui);
    make_exec(&flat_cli);
    let flat_prefix = bundled_cli_dir_for_exe(Some(&flat_gui));
    assert_eq!(flat_prefix.as_deref(), Some(flat_dir.as_path()));
    let flat_path = build_desktop_path_with_prefix(
        flat_prefix,
        Some(OsStr::new(global_dir.to_string_lossy().as_ref())),
        [],
    );
    assert_eq!(
        resolve_riposte_cli(&flat_path).as_deref(),
        Some(flat_cli.to_string_lossy().as_ref())
    );

    std::fs::remove_dir_all(&root).unwrap();
}

#[gpui_kit::test]
fn embedded_setup_enters_inbox_on_zero_exit_and_preserves_failure_output(cx: &mut TestAppContext) {
    cx.update(initialize);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let handle = runtime.handle().clone();
    let mut shell = None;
    let window = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let s = cx.new(|cx| {
            let mut shell = super::AppShell::new(
                Err(super::StartupFailure::MissingConfig(
                    "config.toml not found".into(),
                )),
                None,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
                handle.clone(),
                w,
                cx,
            );
            shell.retry_override = Some(Arc::new(|| {
                Ok(Arc::new(DemoBackend::new()) as Arc<dyn super::UiBackend>)
            }));
            shell
        });
        shell = Some(s.clone());
        gpui_kit::base::Root::new(s, w, cx)
    });
    let shell = shell.unwrap();
    let draw = |cx: &mut TestAppContext| {
        for _ in 0..3 {
            runtime.block_on(tokio::task::yield_now());
            cx.run_until_parked();
            cx.update_window(window.into(), |_, w, cx| w.render_frame(cx))
                .unwrap();
        }
    };
    draw(cx);
    // Start setup with a failing exit: output stays visible and offers recovery controls.
    cx.update_window(window.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.start_setup_fixture("riposte setup\r\nerror: gh not signed in\r\n", w, cx);
            s.handle_setup_exit(Some(1), None, w, cx);
        });
    })
    .unwrap();
    draw(cx);
    cx.update_window(window.into(), |_, w, _| {
        assert!(w.try_find("Run setup again").is_some());
        assert!(w.try_find("Back").is_some());
    })
    .unwrap();

    // Exit 0 automatically invokes retry_live and enters the Inbox.
    cx.update_window(window.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            if let super::ShellState::Startup {
                setup: Some(term), ..
            } = &mut s.state
            {
                term.ended = false;
            }
            s.handle_setup_exit(Some(0), None, w, cx);
        });
    })
    .unwrap();
    draw(cx);
    let is_ready = shell.read_with(cx, |s, _| {
        matches!(s.state, super::ShellState::Ready { .. })
    });
    assert!(
        is_ready,
        "exit 0 setup must automatically transition into Inbox"
    );
}

#[gpui_kit::test]
fn settings_health_page_and_update_banner_work_safely_in_demo_mode(cx: &mut TestAppContext) {
    use riposte_app::updates::UpdateCheckOutcome;
    use riposte_core::version::{ReleaseNotes, ReleaseVersion};

    let t = TestInbox::new(cx);
    // Demo mode never automatically starts a network update check.
    t.update(cx, |v, _, _| {
        assert!(!v.update_checking && v.available_update.is_none());
    });

    // Simulate discovering a newer version with release notes, verify toast preview, What's new
    // modal, validated GitHub download link, and dismissal.
    let current = ReleaseVersion::parse("0.6.4").unwrap();
    let latest = ReleaseVersion::parse("0.7.0").unwrap();
    let notes = ReleaseNotes::parse(
        "Introduces Desktop Inbox with unified notifications.\n\n## What’s new\n\n- **Unified notifications:** Floating toasts and Notification Center.\n- **Smart repo discovery:** One-click folder linking.\n\n## Downloads\n\n- Riposte.dmg",
    );
    t.update(cx, |v, _, cx| {
        v.apply_update_outcome(
            UpdateCheckOutcome::UpdateAvailable {
                current,
                latest,
                notes: notes.clone(),
                cached: false,
            },
            false,
            cx,
        );
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(w.try_find("What's new").is_some());
        assert!(w.try_find("Hide").is_some());
        let entry = v
            .notifications
            .entries()
            .iter()
            .find(|e| e.tag == super::notifications::UPDATE_NOTIFICATION_TAG)
            .expect("update notification entry");
        assert_eq!(
            entry.body,
            "Introduces Desktop Inbox with unified notifications."
        );
        assert!(entry.unread);
    });

    // Clicking What's new opens the dedicated modal and marks the update notification read.
    t.click(cx, "What's new");
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::ReleaseNotes(latest)));
        assert!(w.try_find("release-notes-modal").is_some());
        assert!(w.try_find("Download on GitHub").is_some());
        assert!(w.try_find("Close").is_some());
        let entry = v
            .notifications
            .entries()
            .iter()
            .find(|e| e.tag == super::notifications::UPDATE_NOTIFICATION_TAG)
            .expect("update notification entry");
        assert!(!entry.unread);
    });

    // Keyboard scroll and Escape close the modal cleanly and return to the board.
    t.keys(cx, "j");
    t.keys(cx, "escape");
    t.update(cx, |v, w, _| {
        assert!(v.dialog.is_none());
        assert!(w.try_find("What's new").is_some());
        assert!(w.try_find("Hide").is_some());
    });

    // Re-open via Notification Center and verify Download on GitHub opens the validated URL and
    // closes the release-notes modal so feedback toast renders cleanly.
    t.click(cx, "Notifications");
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::Notices));
        assert!(w.try_find("What's new").is_some());
    });
    t.click(cx, "What's new");
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::ReleaseNotes(latest)));
        assert!(w.try_find("release-notes-modal").is_some());
    });
    t.click(cx, "Download on GitHub");
    t.wait(cx, |v, _| {
        v.dialog.is_none()
            && v.notifications.latest_entry().is_some_and(|e| {
                e.body
                    .contains("https://github.com/zunh-dev/riposte/releases/tag/v0.7.0")
            })
    });

    // Hiding dismisses the update toast.
    t.click(cx, "Hide");
    t.update(cx, |v, w, _| {
        assert!(v.update_dismissed);
        assert!(w.try_find("What's new").is_none());
    });

    // Commands palette still exposes "What's new in Riposte" even after hiding the toast.
    t.click(cx, "Commands");
    t.keys(cx, "w h a t");
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::Commands));
        assert!(w.try_find("What's new in Riposte").is_some());
    });
    t.click(cx, "What's new in Riposte");
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::ReleaseNotes(latest)));
        assert!(w.try_find("release-notes-modal").is_some());
    });
    t.click(cx, "Close");
    t.update(cx, |v, _, _| {
        assert!(v.dialog.is_none());
    });

    // Open Settings -> Updates in demo mode: renders Desktop updates + Skills + What's new button
    // for clean Settings and keeps disk untouched, while Health focuses on Doctor diagnostics.
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.click(cx, "settings-Updates");
    t.update(cx, |v, w, _| {
        let s = v.settings.as_ref().unwrap();
        assert!(s.health.is_some());
        assert!(w.try_find("updates-desktop-card").is_some());
        assert!(w.try_find("updates-skills-card").is_some());
        assert!(w.try_find("toggle-check").is_some());
        assert!(w.try_find("health-doctor-card").is_none());
        assert!(w.try_find("What's new").is_some());
        assert!(w.try_find("Install / update skills").is_some());
        assert!(w.try_find("Check for updates").is_some());
    });
    t.click(cx, "settings-Health");
    t.update(cx, |_, w, _| {
        assert!(w.try_find("health-doctor-card").is_some());
        assert!(w.try_find("updates-desktop-card").is_none());
        assert!(w.try_find("updates-skills-card").is_none());
    });
    t.click(cx, "settings-Updates");
    t.click(cx, "Install / update skills");
    t.update(cx, |v, _, _| {
        let s = v.settings.as_ref().unwrap();
        assert!(
            s.health_summary
                .as_deref()
                .is_some_and(|m| m.contains("Demo mode"))
        );
    });
    t.click(cx, "Check for updates");
    t.update(cx, |v, _, _| {
        assert!(
            v.update_status
                .as_deref()
                .is_some_and(|m| m.contains("Demo mode"))
        );
    });

    // Opening What's new from clean Updates transitions to the dedicated release-notes modal.
    t.click(cx, "What's new");
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::ReleaseNotes(latest)));
        assert!(w.try_find("release-notes-modal").is_some());
        let close = w.find("release-notes-close");
        assert_eq!(close.role(), Some(gpui_kit::Role::Button));
        assert_eq!(close.label(), Some("Close"));
        assert_eq!(close.bounds().size, size(px(32.), px(32.)));
    });
    t.click(cx, "release-notes-close");
    t.update(cx, |v, _, _| {
        assert!(v.dialog.is_none());
    });

    // When Settings has unsaved edits, Updates keeps "View release" so edits are never discarded.
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.click(cx, "settings-General");
    t.click(cx, "toggle-emoji");
    t.click(cx, "settings-Updates");
    t.update(cx, |v, w, _| {
        let s = v.settings.as_ref().unwrap();
        assert!(s.is_dirty());
        assert!(w.try_find("View release").is_some());
        assert!(w.try_find("What's new").is_none());
    });
    t.click(cx, "Cancel");
    t.update(cx, |v, _, _| {
        assert!(v.dialog.is_none());
    });
}

#[gpui_kit::test]
fn update_release_notes_modal_falls_back_cleanly_when_body_is_missing(cx: &mut TestAppContext) {
    use riposte_app::updates::UpdateCheckOutcome;
    use riposte_core::version::ReleaseVersion;

    let t = TestInbox::new(cx);
    let current = ReleaseVersion::parse("0.7.2").unwrap();
    let latest = ReleaseVersion::parse("0.8.0").unwrap();
    t.update(cx, |v, _, cx| {
        v.apply_update_outcome(
            UpdateCheckOutcome::UpdateAvailable {
                current,
                latest,
                notes: None,
                cached: false,
            },
            false,
            cx,
        );
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(w.try_find("What's new").is_some());
        let entry = v
            .notifications
            .entries()
            .iter()
            .find(|e| e.tag == super::notifications::UPDATE_NOTIFICATION_TAG)
            .expect("update entry");
        assert_eq!(
            entry.body,
            "A newer stable desktop release is ready to view on GitHub."
        );
    });
    t.click(cx, "What's new");
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::ReleaseNotes(latest)));
        assert!(w.try_find("release-notes-modal").is_some());
        assert!(w.try_find("Download on GitHub").is_some());
    });

    // Inline feedback renders inside the release-notes modal when an error occurs.
    t.update(cx, |v, _, cx| {
        v.dialog_feedback = Some("Could not open browser.".into());
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert!(w.try_find("release-notes-inline-feedback").is_some());
    });

    // Applying a newer version while open refreshes the open modal target instead of going stale.
    let newer = ReleaseVersion::parse("0.8.1").unwrap();
    t.update(cx, |v, _, cx| {
        v.apply_update_outcome(
            UpdateCheckOutcome::UpdateAvailable {
                current,
                latest: newer,
                notes: None,
                cached: false,
            },
            false,
            cx,
        );
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(v.dialog == Some(Dialog::ReleaseNotes(newer)));
    });

    t.click(cx, "Download on GitHub");
    t.wait(cx, |v, _| {
        v.dialog.is_none()
            && v.notifications.latest_entry().is_some_and(|e| {
                e.body
                    .contains("https://github.com/zunh-dev/riposte/releases/tag/v0.8.1")
            })
    });
}

#[test]
fn provider_skill_summary_handles_single_and_multi_dir_providers() {
    use riposte_app::skills::{
        EMBEDDED_VERSION, SkillEnv, SkillFileStatus, SkillInstallState, SkillName, inspect_skills,
        load_embedded_skills,
    };
    use riposte_core::agent::AgentProvider;
    use std::path::PathBuf;

    let env = SkillEnv::new(
        Some(PathBuf::from("/nonexistent/riposte-test-home")),
        None,
        Some(PathBuf::from("/nonexistent/riposte-test-xdg")),
    );
    let assets = load_embedded_skills();
    let missing_files = inspect_skills(&env, &AgentProvider::ALL, &assets).unwrap();

    // Real provider layout: Claude has 1 skill dir (4 files); Antigravity, Codex, Grok have 2 (8 files).
    assert_eq!(
        super::settings::provider_skill_summary(AgentProvider::Claude, &missing_files),
        ("4 missing".into(), false)
    );
    for provider in [
        AgentProvider::Antigravity,
        AgentProvider::Codex,
        AgentProvider::Grok,
    ] {
        assert_eq!(
            super::settings::provider_skill_summary(provider, &missing_files),
            ("8 files missing (2 dirs)".into(), false)
        );
    }

    // All files up to date across every provider directory must report 4/4 (not 8/4).
    let up_to_date_files: Vec<SkillFileStatus> = missing_files
        .iter()
        .cloned()
        .map(|mut status| {
            status.state = SkillInstallState::UpToDate {
                version: EMBEDDED_VERSION.to_owned(),
            };
            status
        })
        .collect();
    assert_eq!(
        super::settings::provider_skill_summary(AgentProvider::Claude, &up_to_date_files),
        ("Up to date (4/4)".into(), true)
    );
    for provider in [
        AgentProvider::Antigravity,
        AgentProvider::Codex,
        AgentProvider::Grok,
    ] {
        assert_eq!(
            super::settings::provider_skill_summary(provider, &up_to_date_files),
            ("Up to date (4/4 · 2 dirs)".into(), true)
        );
    }

    // Mixed multi-dir states clarify file counts and directory count.
    let mut mixed_antigravity = up_to_date_files.clone();
    for status in &mut mixed_antigravity {
        if status.target_path.to_string_lossy().contains(".gemini") {
            status.state = SkillInstallState::NotInstalled;
        }
    }
    assert_eq!(
        super::settings::provider_skill_summary(AgentProvider::Antigravity, &mixed_antigravity),
        ("4 files up to date · 4 missing (2 dirs)".into(), false)
    );

    let mut one_hand_edited = up_to_date_files.clone();
    if let Some(first) = one_hand_edited
        .iter_mut()
        .find(|s| s.providers.contains(&AgentProvider::Codex))
    {
        first.state = SkillInstallState::HandEdited {
            installed_version: Some("0.7.0".into()),
            expected_version: EMBEDDED_VERSION.to_owned(),
        };
    }
    assert_eq!(
        super::settings::provider_skill_summary(AgentProvider::Codex, &one_hand_edited),
        ("7 files up to date · 1 hand-edited (2 dirs)".into(), false)
    );

    // Singular "file" when exactly one file is in the first multi-dir status bucket.
    let mut single_up_to_date = missing_files.clone();
    if let Some(first) = single_up_to_date
        .iter_mut()
        .find(|s| s.providers.contains(&AgentProvider::Grok))
    {
        first.state = SkillInstallState::UpToDate {
            version: EMBEDDED_VERSION.to_owned(),
        };
    }
    assert_eq!(
        super::settings::provider_skill_summary(AgentProvider::Grok, &single_up_to_date),
        ("1 file up to date · 7 missing (2 dirs)".into(), false)
    );

    // Outdated across all files in two dirs.
    let outdated_files: Vec<SkillFileStatus> = missing_files
        .iter()
        .cloned()
        .map(|mut status| {
            status.state = SkillInstallState::OutdatedManaged {
                installed_version: Some("0.7.0".into()),
                expected_version: EMBEDDED_VERSION.to_owned(),
            };
            status
        })
        .collect();
    assert_eq!(
        super::settings::provider_skill_summary(AgentProvider::Antigravity, &outdated_files),
        ("8 files outdated (2 dirs)".into(), false)
    );

    // Single-dir mixed states stay concise without redundant "files"/"dirs" wording.
    let mut mixed_claude = up_to_date_files.clone();
    let mut claude_entries: Vec<_> = mixed_claude
        .iter_mut()
        .filter(|s| s.providers.contains(&AgentProvider::Claude))
        .collect();
    claude_entries[0].state = SkillInstallState::OutdatedManaged {
        installed_version: Some("0.7.0".into()),
        expected_version: EMBEDDED_VERSION.to_owned(),
    };
    claude_entries[1].state = SkillInstallState::HandEdited {
        installed_version: Some("0.7.0".into()),
        expected_version: EMBEDDED_VERSION.to_owned(),
    };
    assert_eq!(
        super::settings::provider_skill_summary(AgentProvider::Claude, &mixed_claude),
        ("2 up to date · 1 outdated · 1 hand-edited".into(), false)
    );

    // Uninspected and partial-skill edge cases.
    assert_eq!(
        super::settings::provider_skill_summary(AgentProvider::Claude, &[]),
        ("Not inspected".into(), false)
    );
    let partial_claude: Vec<_> = up_to_date_files
        .iter()
        .filter(|s| s.providers.contains(&AgentProvider::Claude) && s.skill != SkillName::Riposte)
        .cloned()
        .collect();
    assert_eq!(
        super::settings::provider_skill_summary(AgentProvider::Claude, &partial_claude),
        ("Up to date (3/4)".into(), false)
    );
}

#[gpui_kit::test]
fn settings_health_renders_multi_dir_skill_counts_without_overflow(cx: &mut TestAppContext) {
    use riposte_app::skills::{
        EMBEDDED_VERSION, SkillEnv, SkillInstallState, inspect_skills, load_embedded_skills,
    };
    use riposte_core::agent::AgentProvider;
    use std::path::PathBuf;

    let env = SkillEnv::new(
        Some(PathBuf::from("/nonexistent/riposte-test-home")),
        None,
        Some(PathBuf::from("/nonexistent/riposte-test-xdg")),
    );
    let assets = load_embedded_skills();
    let up_to_date_files: Vec<_> = inspect_skills(&env, &AgentProvider::ALL, &assets)
        .unwrap()
        .into_iter()
        .map(|mut status| {
            status.state = SkillInstallState::UpToDate {
                version: EMBEDDED_VERSION.to_owned(),
            };
            status
        })
        .collect();

    let t = TestInbox::new(cx);
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.click(cx, "settings-Updates");
    t.update(cx, |v, _, cx| {
        if let Some(health) = v.settings.as_mut().and_then(|s| s.health.as_mut()) {
            health.skills = up_to_date_files;
        }
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        let health = v.settings.as_ref().unwrap().health.as_ref().unwrap();
        assert_eq!(
            super::settings::provider_skill_summary(AgentProvider::Claude, &health.skills),
            ("Up to date (4/4)".into(), true)
        );
        let claude_height = w.find("health-skill-claude").bounds().size.height;
        assert!(claude_height > px(0.));
        for provider in [
            AgentProvider::Antigravity,
            AgentProvider::Codex,
            AgentProvider::Grok,
        ] {
            assert_eq!(
                super::settings::provider_skill_summary(provider, &health.skills),
                ("Up to date (4/4 · 2 dirs)".into(), true)
            );
            assert_eq!(
                w.find(format!("health-skill-{}", provider.id()))
                    .bounds()
                    .size
                    .height,
                claude_height
            );
        }
    });
}

#[gpui_kit::test]
fn approve_hold_allows_confirm_while_ci_checks_are_in_progress(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    let key = riposte_core::pull::PrKey::parse("acme/web-app#95").unwrap();
    let head = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned();
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        let d = s.pr_details.get_mut(&key).unwrap();
        let hold = d.open_hold.as_mut().unwrap();
        hold.action_kind = riposte_core::agent::HoldActionKind::Approve;
        hold.merge_plan = None;
        hold.review_lines = vec!["Local tests pass; approving while CI finishes.".into()];
        hold.head_sha = head.clone();
        hold.verification = HoldVerification::Verified;
        hold.readiness_evidence = Some(riposte_core::agent::HoldReadinessEvidence {
            head_sha: head,
            checks_summary: "Required checks running (2 pending)".into(),
            checks_passing: false,
            checks_pending: true,
            approvers: vec![],
            unresolved_points: 0,
            mergeable_clean: false,
            mergeability: Some(riposte_core::pull::Mergeability::Blocked),
        });
        d.hold_verification = Some(HoldVerification::Verified);
        d.pull_request.head_sha = hold.head_sha.clone();
        v.receive(Arc::new(s), w, cx);
    });
    t.click(cx, "Review approval…");
    t.update(cx, |v, w, _| {
        let Some(Dialog::Hold {
            plan, defer: false, ..
        }) = &v.dialog
        else {
            panic!("missing hold dialog");
        };
        assert_eq!(decisions::blocked(&v.snapshot, plan), None);
        assert!(
            w.try_find("Confirm approval").is_some(),
            "Confirm approval must be enabled for verified Approve hold with running checks"
        );
    });
}

#[gpui_kit::test]
fn settings_general_edits_refresh_cadence_and_validates_bounds(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(w.try_find("setting-2").is_some(), "focused refresh input");
        assert!(w.try_find("setting-3").is_some(), "unfocused refresh input");
        assert!(
            w.try_find("toggle-check").is_none(),
            "updates toggle lives on Updates tab"
        );
        assert!(v.settings.as_ref().is_some());
    });
    t.update(cx, |v, w, cx| {
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "refresh",
                "focused",
                "10s".into(),
            )),
            w,
            cx,
        );
    });
    t.update(cx, |v, w, cx| {
        v.settings_action(super::settings::Action::Save, w, cx);
        assert!(
            !v.settings.as_ref().unwrap().saving && v.dialog == Some(Dialog::Settings),
            "invalid 10s focused refresh must not save"
        );
    });
    t.update(cx, |v, w, cx| {
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "refresh",
                "focused",
                "20s".into(),
            )),
            w,
            cx,
        );
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "refresh",
                "unfocused",
                "1m".into(),
            )),
            w,
            cx,
        );
        v.settings_action(super::settings::Action::Save, w, cx);
    });
    t.wait(cx, |v, _| v.dialog.is_none());
    t.update(cx, |v, _, _| {
        assert_eq!(v.snapshot.config.refresh_focused_secs, 20);
        assert_eq!(v.snapshot.config.refresh_unfocused_secs, 60);
    });
}

#[gpui_kit::test]
fn settings_agents_edits_and_validates_watch_timings(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.update(cx, |v, w, cx| {
        v.settings_action(
            super::settings::Action::Page(super::settings::Page::Agents),
            w,
            cx,
        );
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert!(w.try_find("setting-2").is_some(), "watch settle input");
        assert!(w.try_find("setting-3").is_some(), "watch max_settle input");
        assert!(w.try_find("setting-4").is_some(), "watch poll input");
    });
    t.update(cx, |v, w, cx| {
        // Reject max_settle < settle.
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "watch",
                "settle",
                "2m".into(),
            )),
            w,
            cx,
        );
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "watch",
                "max_settle",
                "1m".into(),
            )),
            w,
            cx,
        );
        v.settings_action(super::settings::Action::Save, w, cx);
        assert!(
            !v.settings.as_ref().unwrap().saving && v.dialog == Some(Dialog::Settings),
            "invalid max_settle < settle must not save"
        );
    });
    t.update(cx, |v, w, cx| {
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "watch",
                "settle",
                "45s".into(),
            )),
            w,
            cx,
        );
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "watch",
                "max_settle",
                "2m".into(),
            )),
            w,
            cx,
        );
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "watch",
                "poll",
                "30s".into(),
            )),
            w,
            cx,
        );
        v.settings_action(super::settings::Action::Save, w, cx);
    });
    t.wait(cx, |v, _| v.dialog.is_none());
    t.update(cx, |v, _, _| {
        assert_eq!(v.snapshot.config.watch.poll_secs, 30);
        assert_eq!(v.snapshot.config.watch.settle_secs, 45);
        assert_eq!(v.snapshot.config.watch.max_settle_secs, 120);
    });
}

#[gpui_kit::test]
fn stale_skills_warning_clears_when_provider_readiness_updates(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    let target_key = t.update(cx, |v, _, _| {
        v.snapshot
            .board
            .items
            .iter()
            .find(|item| {
                !item.eligible_workflows.is_empty()
                    && v.snapshot
                        .pr_details
                        .get(&item.key)
                        .is_some_and(|d| d.session.is_none())
            })
            .expect("idle eligible PR")
            .key
            .clone()
    });
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        for r in &mut s.provider_readiness {
            r.state = riposte_app::agent::ProviderReadinessState::SkillsMismatch {
                installed_version: "0.6.3".into(),
                expected_version: "0.7.2".into(),
            };
            r.reason = "Skills 0.6.3 != 0.7.2".into();
            r.remedy = format!("Run `riposte skills install --agent {}`", r.provider.id());
        }
        v.receive(Arc::new(s), w, cx);
        v.act(super::Intent::Select(target_key.clone()), w, cx);
    });
    t.draw(cx);
    // Once readiness updates back to Ready (after RefreshProviderReadiness), the warning clears.
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        for r in &mut s.provider_readiness {
            r.state = riposte_app::agent::ProviderReadinessState::Ready;
            r.reason = "Ready".into();
            r.remedy.clear();
        }
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(v.snapshot.provider_readiness.iter().all(|r| r.is_ready()));
    });
}

fn remove_demo_repo(client: &DemoBackend, repo_slug: &str) {
    use riposte_app::backend::UiBackend;
    let doc = client.open_settings().expect("open demo settings");
    let needle = format!("name = \"{repo_slug}\"");
    let blocks: Vec<&str> = doc
        .text()
        .split("\n\n")
        .filter(|block| !(block.trim_start().starts_with("[[repo]]") && block.contains(&needle)))
        .collect();
    let updated = format!("{}\n", blocks.join("\n\n"));
    client
        .save_settings(&doc, &updated)
        .expect("save modified demo settings");
}

fn first_idle_pr_for_repo(inbox: &Inbox, repo_slug: &str) -> riposte_core::pull::PrKey {
    inbox
        .snapshot
        .board
        .items
        .iter()
        .find(|item| {
            item.key.repo_slug().eq_ignore_ascii_case(repo_slug)
                && !item.eligible_workflows.is_empty()
                && inbox
                    .snapshot
                    .pr_details
                    .get(&item.key)
                    .is_some_and(|d| d.session.is_none())
        })
        .expect("idle eligible PR for repo")
        .key
        .clone()
}

#[gpui_kit::test]
fn missing_repo_folder_auto_discovers_and_links_in_one_click(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    remove_demo_repo(&t.client, "acme/design-kit");
    t.wait(cx, |v, _| {
        v.snapshot
            .config
            .repo_mappings
            .iter()
            .all(|r| !r.name.eq_ignore_ascii_case("acme/design-kit"))
    });
    let key = t.update(cx, |v, _, _| first_idle_pr_for_repo(v, "acme/design-kit"));
    t.update(cx, |v, w, cx| {
        v.repo_finder_override = Some(Arc::new(|slug, _| {
            slug.eq_ignore_ascii_case("acme/design-kit").then(|| {
                riposte_app::flows::DiscoveredClone {
                    repo_slug: "acme/design-kit".to_owned(),
                    absolute_path: std::path::PathBuf::from("/demo/dev/design-kit"),
                    config_folder: "~/dev/design-kit".to_owned(),
                    is_primary_clone: true,
                }
            })
        }));
        v.act(super::Intent::Select(key.clone()), w, cx);
    });
    t.wait(cx, |v, _| {
        matches!(
            v.repo_discovery.get("acme/design-kit"),
            Some(super::repo_folder::RepoFolderState::Found(_))
        )
    });
    t.update(cx, |_, w, _| {
        assert!(w.try_find("Link folder").is_some());
        assert!(w.try_find("Choose another…").is_some());
    });
    t.click(cx, "Link folder");
    t.wait(cx, |v, _| {
        matches!(
            v.snapshot
                .pr_details
                .get(&key)
                .map(|d| &d.repo_diagnostic),
            Some(riposte_app::agent::RepoFolderDiagnostic::Mapped { folder, .. })
                if folder == std::path::Path::new("~/dev/design-kit")
        )
    });
    t.update(cx, |v, w, _| {
        assert!(!v.repo_discovery.contains_key("acme/design-kit"));
        assert!(w.try_find("Link folder").is_none());
    });
}

#[gpui_kit::test]
fn choose_repo_folder_validates_origin_refuses_mismatch_and_supports_link_anyway(
    cx: &mut TestAppContext,
) {
    use riposte_app::flows::LocalFolderInspection;
    let t = TestInbox::new(cx);
    remove_demo_repo(&t.client, "acme/design-kit");
    t.wait(cx, |v, _| {
        v.snapshot
            .config
            .repo_mappings
            .iter()
            .all(|r| !r.name.eq_ignore_ascii_case("acme/design-kit"))
    });
    let key = t.update(cx, |v, _, _| first_idle_pr_for_repo(v, "acme/design-kit"));
    t.update(cx, |v, w, cx| {
        v.repo_inspector_override = Some(Arc::new(|path, expected| {
            let s = path.to_string_lossy();
            if s.ends_with("wrong") {
                LocalFolderInspection::WrongOrigin {
                    expected_repo_slug: expected.to_owned(),
                    actual_repo_slug: "acme/web-app".to_owned(),
                    config_folder: "~/dev/web-app".to_owned(),
                }
            } else if s.ends_with("non-git") {
                LocalFolderInspection::NotGitRepo {
                    config_folder: "~/plain".to_owned(),
                }
            } else {
                LocalFolderInspection::MissingGitHubOrigin {
                    expected_repo_slug: expected.to_owned(),
                    config_folder: "~/work/design-kit".to_owned(),
                }
            }
        }));
        v.act(super::Intent::Select(key.clone()), w, cx);
    });
    t.draw(cx);

    // 1. Wrong-origin clone is refused without modifying config.
    t.click(cx, "Choose folder…");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|opts| {
        assert!(opts.directories && !opts.files && !opts.multiple);
        Some(vec![std::path::PathBuf::from("/tmp/wrong")])
    });
    t.wait(cx, |v, _| {
        matches!(
            v.repo_discovery.get("acme/design-kit"),
            Some(super::repo_folder::RepoFolderState::Rejected(msg))
                if msg.contains("acme/web-app")
        )
    });
    assert!(
        t.client
            .current_snapshot()
            .config
            .repo_mappings
            .iter()
            .all(|r| !r.name.eq_ignore_ascii_case("acme/design-kit"))
    );

    // 2. Non-Git folder is refused without modifying config.
    t.click(cx, "Choose folder…");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![std::path::PathBuf::from("/tmp/non-git")]));
    t.wait(cx, |v, _| {
        matches!(
            v.repo_discovery.get("acme/design-kit"),
            Some(super::repo_folder::RepoFolderState::Rejected(msg))
                if msg.contains(".git")
        )
    });

    // 3. Valid Git repo with unrecognized remote requires explicit "Link anyway".
    t.click(cx, "Choose folder…");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![std::path::PathBuf::from("/tmp/custom-ssh")]));
    t.wait(cx, |v, _| {
        matches!(
            v.repo_discovery.get("acme/design-kit"),
            Some(super::repo_folder::RepoFolderState::UnverifiedOrigin { config_folder, .. })
                if config_folder == "~/work/design-kit"
        )
    });
    assert!(
        t.client
            .current_snapshot()
            .config
            .repo_mappings
            .iter()
            .all(|r| !r.name.eq_ignore_ascii_case("acme/design-kit"))
    );
    t.click(cx, "Link anyway");
    t.wait(cx, |v, _| {
        matches!(
            v.snapshot
                .pr_details
                .get(&key)
                .map(|d| &d.repo_diagnostic),
            Some(riposte_app::agent::RepoFolderDiagnostic::Mapped { folder, .. })
                if folder == std::path::Path::new("~/work/design-kit")
        )
    });
}

#[gpui_kit::test]
fn demo_mode_keeps_repo_folder_discovery_off_disk(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    remove_demo_repo(&t.client, "acme/design-kit");
    t.wait(cx, |v, _| {
        v.snapshot
            .config
            .repo_mappings
            .iter()
            .all(|r| !r.name.eq_ignore_ascii_case("acme/design-kit"))
    });
    let key = t.update(cx, |v, _, _| first_idle_pr_for_repo(v, "acme/design-kit"));
    t.update(cx, |v, w, cx| {
        v.act(super::Intent::Select(key.clone()), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(
            v.repo_discovery.is_empty(),
            "demo mode must not auto-scan disk"
        );
        assert!(w.try_find("Link demo folder").is_some());
        assert!(w.try_find("Open Settings").is_some());
        assert!(w.try_find("Choose folder…").is_none());
    });
    t.click(cx, "Link demo folder");
    assert!(
        !cx.did_prompt_for_paths(),
        "demo mode must not open native OS folder picker"
    );
    t.wait(cx, |v, _| {
        matches!(
            v.snapshot
                .pr_details
                .get(&key)
                .map(|d| &d.repo_diagnostic),
            Some(riposte_app::agent::RepoFolderDiagnostic::Mapped { folder, .. })
                if folder == std::path::Path::new("/demo/acme/design-kit")
        )
    });
}

#[gpui_kit::test]
fn choose_folder_matched_cancel_and_same_path_relink_do_not_stick(cx: &mut TestAppContext) {
    use riposte_app::flows::LocalFolderInspection;
    let t = TestInbox::new(cx);
    remove_demo_repo(&t.client, "acme/design-kit");
    t.wait(cx, |v, _| {
        v.snapshot
            .config
            .repo_mappings
            .iter()
            .all(|r| !r.name.eq_ignore_ascii_case("acme/design-kit"))
    });
    let key = t.update(cx, |v, _, _| first_idle_pr_for_repo(v, "acme/design-kit"));
    t.update(cx, |v, w, cx| {
        v.repo_inspector_override =
            Some(Arc::new(|path, expected| LocalFolderInspection::Matched {
                repo_slug: expected.to_owned(),
                absolute_path: path.to_path_buf(),
                config_folder: "~/dev/design-kit".to_owned(),
                is_primary_clone: true,
            }));
        v.act(super::Intent::Select(key.clone()), w, cx);
    });
    t.draw(cx);

    // 1. Cancelling the native folder picker resets choosing_repo_folder cleanly.
    t.click(cx, "Choose folder…");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
    t.wait(cx, |v, _| !v.choosing_repo_folder);
    assert!(
        t.client
            .current_snapshot()
            .config
            .repo_mappings
            .iter()
            .all(|r| !r.name.eq_ignore_ascii_case("acme/design-kit"))
    );

    // 2. Picking a matched clone links immediately.
    t.click(cx, "Choose folder…");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![std::path::PathBuf::from("/tmp/design-kit")]));
    t.wait(cx, |v, _| {
        matches!(
            v.snapshot
                .pr_details
                .get(&key)
                .map(|d| &d.repo_diagnostic),
            Some(riposte_app::agent::RepoFolderDiagnostic::Mapped { folder, .. })
                if folder == std::path::Path::new("~/dev/design-kit")
        )
    });

    // 3. Re-linking the exact same path on a MissingFolder (no bytes changed in config.toml)
    // must clear Linking instead of getting stuck.
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        if let Some(d) = s.pr_details.get_mut(&key) {
            d.repo_diagnostic = riposte_app::agent::RepoFolderDiagnostic::MissingFolder {
                repo_slug: "acme/design-kit".to_owned(),
                folder: std::path::PathBuf::from("~/dev/design-kit"),
            };
        }
        v.receive(Arc::new(s), w, cx);
        v.link_repo_folder(
            "acme/design-kit".to_owned(),
            "~/dev/design-kit".to_owned(),
            w,
            cx,
        );
    });
    t.wait(cx, |v, _| {
        !matches!(
            v.repo_discovery.get("acme/design-kit"),
            Some(super::repo_folder::RepoFolderState::Linking(_))
        )
    });
}

#[test]
fn macos_app_bundle_detection_requires_app_contents_macos_and_info_plist() {
    let dir = std::env::temp_dir().join(format!("riposte-bundle-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let macos_dir = dir.join("Riposte.app/Contents/MacOS");
    std::fs::create_dir_all(&macos_dir).unwrap();
    let exe = macos_dir.join("Riposte");
    std::fs::write(&exe, b"bin").unwrap();

    // Without Info.plist, must return false.
    assert!(!super::notifications::is_macos_app_bundle_exe(Some(&exe)));

    // With Info.plist lacking CFBundleIdentifier, empty value, or commented key, must return false.
    let plist = dir.join("Riposte.app/Contents/Info.plist");
    std::fs::write(&plist, "<plist><dict></dict></plist>").unwrap();
    assert!(!super::notifications::is_macos_app_bundle_exe(Some(&exe)));

    std::fs::write(
        &plist,
        "<plist><dict><key>CFBundleIdentifier</key><string>   </string></dict></plist>",
    )
    .unwrap();
    assert!(!super::notifications::is_macos_app_bundle_exe(Some(&exe)));

    std::fs::write(
        &plist,
        "<plist><dict><!-- <key>CFBundleIdentifier</key><string>dev.zunh.riposte</string> --></dict></plist>",
    )
    .unwrap();
    assert!(!super::notifications::is_macos_app_bundle_exe(Some(&exe)));

    // Binary plist (`bplist00`) carrying CFBundleIdentifier returns true.
    std::fs::write(
        &plist,
        b"bplist00\x00CFBundleIdentifier\x00dev.zunh.riposte",
    )
    .unwrap();
    assert!(super::notifications::is_macos_app_bundle_exe(Some(&exe)));

    // With valid XML Info.plist carrying non-empty CFBundleIdentifier, returns true.
    std::fs::write(
        &plist,
        "<plist><dict><key>CFBundleIdentifier</key><string>dev.zunh.riposte</string></dict></plist>",
    )
    .unwrap();
    assert!(super::notifications::is_macos_app_bundle_exe(Some(&exe)));

    // Unbundled binary returns false.
    let plain_exe = dir.join("target/debug/riposte-gui");
    std::fs::create_dir_all(plain_exe.parent().unwrap()).unwrap();
    std::fs::write(&plain_exe, b"bin").unwrap();
    assert!(!super::notifications::is_macos_app_bundle_exe(Some(
        &plain_exe
    )));
    assert!(!super::notifications::is_macos_app_bundle_exe(None));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn desktop_terminal_host_routes_native_respects_sound_and_falls_back_when_unbundled() {
    use riposte_app::{
        host::{
            AlertDeliveryChannel, HostCapabilities, HostPlatform, StubHostEnv, SystemTerminalHost,
            TerminalHost,
        },
        program::{
            BoxFuture, CancellationToken, FakeClock, ProgramError, ProgramOutput, ProgramRunner,
            ProgramSpec, ProgramStream,
        },
    };
    use riposte_core::alert::{AlertConfig, AlertEvent, PersonNeededKind, coalesce_alerts};
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct CapturingRunner {
        calls: Mutex<Vec<ProgramSpec>>,
    }
    impl ProgramRunner for CapturingRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            self.calls.lock().unwrap().push(spec.clone());
            Box::pin(async {
                Ok(ProgramOutput {
                    status_code: 0,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                })
            })
        }
        fn run_cancellable<'a>(
            &'a self,
            spec: &'a ProgramSpec,
            _cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            self.run(spec)
        }
        fn spawn_stream(&self, _spec: &ProgramSpec) -> Result<ProgramStream, ProgramError> {
            Err(ProgramError::BinaryNotFound {
                program: "unused".into(),
            })
        }
        fn run_interactive_handoff<'a>(
            &'a self,
            _spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<i32, ProgramError>> {
            Box::pin(async { Ok(0) })
        }
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let now = jiff::Timestamp::UNIX_EPOCH;
    let ev = AlertEvent::person_needed(
        riposte_core::pull::PrKey::parse("acme/api#118").unwrap(),
        "API-402 Fix backoff",
        "Claude asks to approve",
        "sess-1",
        riposte_core::agent::AgentProvider::Claude,
        PersonNeededKind::Hold {
            hold_id: "h-1".into(),
            revision: 1,
            action_kind: riposte_core::agent::HoldActionKind::Approve,
        },
        now,
    );
    let alert = coalesce_alerts(&[ev], false).unwrap();

    rt.block_on(async {
        let runner = Arc::new(CapturingRunner::default());
        let env = Arc::new(
            StubHostEnv::default()
                .with_platform(HostPlatform::MacOs)
                .with_binaries(["osascript", "afplay"]),
        );
        let caps = HostCapabilities {
            platform: HostPlatform::MacOs,
            ..HostCapabilities::default()
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let active = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let host = super::notifications::DesktopTerminalHost::new(
            SystemTerminalHost::new(
                caps.clone(),
                env.clone(),
                runner.clone(),
                Arc::new(FakeClock::new(now)),
                Box::new(std::io::sink()),
            ),
            Some(tx),
            active.clone(),
        );

        // 0. Active window suppresses both banner and sound synchronously.
        active.store(true, std::sync::atomic::Ordering::Release);
        let focused = host
            .dispatch_alert(&alert, AlertConfig::default())
            .await
            .unwrap();
        assert!(matches!(focused, AlertDeliveryChannel::Suppressed { .. }));
        assert!(rx.try_recv().is_err());
        assert!(runner.calls.lock().unwrap().is_empty());
        active.store(false, std::sync::atomic::Ordering::Release);

        // 1. notify = false suppresses completely (no banner, no sound).
        let suppressed = host
            .dispatch_alert(
                &alert,
                AlertConfig {
                    notify: false,
                    sound: true,
                    ..AlertConfig::default()
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            suppressed,
            AlertDeliveryChannel::Suppressed { .. }
        ));
        assert!(rx.try_recv().is_err());
        assert!(runner.calls.lock().unwrap().is_empty());

        // 2. Native channel with sound = false delivers banner and spawns zero audio/osascript.
        let silent = host
            .dispatch_alert(
                &alert,
                AlertConfig {
                    notify: true,
                    sound: false,
                    ..AlertConfig::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(silent, AlertDeliveryChannel::OsNative { with_sound: false });
        let posted = rx.recv().await.unwrap();
        assert_eq!(posted.tag, "pr:acme/api#118");
        assert_eq!(posted.title, "Claude asks to approve");
        assert!(runner.calls.lock().unwrap().is_empty());

        // 3. Native channel with sound = true delivers banner and plays afplay ONLY (no osascript).
        let noisy = host
            .dispatch_alert(
                &alert,
                AlertConfig {
                    notify: true,
                    sound: true,
                    ..AlertConfig::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(noisy, AlertDeliveryChannel::OsNative { with_sound: true });
        assert!(rx.recv().await.is_some());
        let calls = std::mem::take(&mut *runner.calls.lock().unwrap());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, "afplay");

        // 4. Closed notification bridge suppresses cleanly (does not spawn osascript during quit).
        drop(rx);
        let closed = host
            .dispatch_alert(&alert, AlertConfig::default())
            .await
            .unwrap();
        assert!(matches!(closed, AlertDeliveryChannel::Suppressed { .. }));
        assert!(runner.calls.lock().unwrap().is_empty());

        // 5. Linux native channel delivers banner + pw-play only (no notify-send).
        let (linux_tx, mut linux_rx) = tokio::sync::mpsc::channel(4);
        let linux_host = super::notifications::DesktopTerminalHost::new(
            SystemTerminalHost::new(
                HostCapabilities {
                    platform: HostPlatform::Linux,
                    ..HostCapabilities::default()
                },
                Arc::new(
                    StubHostEnv::default()
                        .with_platform(HostPlatform::Linux)
                        .with_binaries(["notify-send", "pw-play"]),
                ),
                runner.clone(),
                Arc::new(FakeClock::new(now)),
                Box::new(std::io::sink()),
            ),
            Some(linux_tx),
            active.clone(),
        );
        let linux_res = linux_host
            .dispatch_alert(&alert, AlertConfig::default())
            .await
            .unwrap();
        assert_eq!(
            linux_res,
            AlertDeliveryChannel::OsNative { with_sound: true }
        );
        assert!(linux_rx.recv().await.is_some());
        let linux_calls = std::mem::take(&mut *runner.calls.lock().unwrap());
        assert_eq!(linux_calls.len(), 1);
        assert_eq!(linux_calls[0].program, "pw-play");

        // 6. Unbundled fallback (native_tx = None) falls back cleanly to osascript + afplay.
        let fallback_host = super::notifications::DesktopTerminalHost::new(
            SystemTerminalHost::new(
                caps,
                env,
                runner.clone(),
                Arc::new(FakeClock::new(now)),
                Box::new(std::io::sink()),
            ),
            None,
            active,
        );
        let fb = fallback_host
            .dispatch_alert(
                &alert,
                AlertConfig {
                    notify: true,
                    sound: true,
                    ..AlertConfig::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(fb, AlertDeliveryChannel::OsNative { with_sound: true });
        let fb_calls = std::mem::take(&mut *runner.calls.lock().unwrap());
        assert_eq!(
            fb_calls
                .iter()
                .map(|c| c.program.as_str())
                .collect::<Vec<_>>(),
            vec!["osascript", "afplay"]
        );
    });
}

#[gpui_kit::test]
fn native_notifications_deliver_replace_handle_safe_actions_and_auto_dismiss(
    cx: &mut TestAppContext,
) {
    use gpui_kit::SystemNotificationResponse;
    use riposte_core::alert::{
        AlertEvent, PersonNeededKind, coalesce_alerts, format_desktop_notification,
    };

    let t = TestInbox::new(cx);
    assert_eq!(
        cx.app_identity(),
        Some((
            super::notifications::APP_BUNDLE_ID.into(),
            super::notifications::APP_DISPLAY_NAME.into(),
        ))
    );

    let now = jiff::Timestamp::UNIX_EPOCH;
    let api_key = riposte_core::pull::PrKey::parse("acme/api#121").unwrap();
    let web_key = riposte_core::pull::PrKey::parse("acme/web-app#95").unwrap();
    let hold_notif = format_desktop_notification(
        &coalesce_alerts(
            &[AlertEvent::person_needed(
                api_key.clone(),
                "API-402 Retry webhook",
                "Claude asks to approve",
                "sess-1",
                riposte_core::agent::AgentProvider::Claude,
                PersonNeededKind::Hold {
                    hold_id: "h-1".into(),
                    revision: 1,
                    action_kind: riposte_core::agent::HoldActionKind::Approve,
                },
                now,
            )],
            false,
        )
        .unwrap(),
    );
    let updated_hold_notif = format_desktop_notification(
        &coalesce_alerts(
            &[AlertEvent::person_needed(
                api_key.clone(),
                "API-402 Retry webhook",
                "Claude needs your input",
                "sess-1",
                riposte_core::agent::AgentProvider::Claude,
                PersonNeededKind::Question {
                    question_id: "q-1".into(),
                    revision: 1,
                },
                now,
            )],
            false,
        )
        .unwrap(),
    );

    // Wire response callback into Inbox and enable system notifications for this live-behavior test.
    let win = t.window;
    let view = t.view.clone();
    cx.update(|cx| {
        cx.on_system_notification_response(move |response, cx| {
            let _ = win.update(cx, |_, w, cx| {
                view.update(cx, |v, cx| v.handle_notification_response(response, w, cx));
            });
        });
    });

    t.update(cx, |v, w, cx| {
        v.allow_system_notifications = true;
        v.deliver_notification(hold_notif.clone(), w, cx);
        v.deliver_notification(updated_hold_notif.clone(), w, cx);
    });
    // Same tag replaces previous delivered banner instead of stacking duplicates.
    assert_eq!(cx.shown_system_notifications().len(), 2);
    let delivered = cx.delivered_system_notifications();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].tag.as_ref(), "pr:acme/api#121");
    assert_eq!(delivered[0].title.as_ref(), "Claude needs your input");
    assert_eq!(
        delivered[0]
            .actions
            .iter()
            .map(|a| a.id.as_ref())
            .collect::<Vec<_>>(),
        vec!["open", "github"]
    );

    // Filter to team WEB and open Week so acme/api#121 is hidden behind filters + Week view.
    t.click(cx, "team-WEB");
    t.click(cx, "Week");
    t.wait(cx, |v, _| v.week && v.team.as_deref() == Some("WEB"));

    // Malformed tag and unknown action ID are safely ignored without dismissing or navigating.
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "pr:not-valid".into(),
        action_id: None,
    });
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "pr:acme/api#121".into(),
        action_id: Some("approve".into()),
    });
    t.draw(cx);
    t.update(cx, |v, _, _| assert!(v.week));
    assert_eq!(cx.delivered_system_notifications().len(), 1);

    // Clicking the notification body reveals acme/api#121, leaves Week, clears blocking team filter,
    // and dismisses the notification.
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "pr:acme/api#121".into(),
        action_id: None,
    });
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(!v.week);
        assert_eq!(v.selected.as_ref(), Some(&api_key));
    });
    assert!(cx.delivered_system_notifications().is_empty());

    // Simulate user switching away from Riposte before clicking "Open on GitHub" while dirty
    // Settings is open: dispatches OpenBrowser WITHOUT destroying Settings or losing edits,
    // and dismisses the notification banner.
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.update(cx, |v, w, cx| {
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Toggle(
                "look", "motion", false,
            )),
            w,
            cx,
        );
        assert!(v.settings.as_ref().unwrap().is_dirty());
    });
    gpui_kit::VisualTestContext::from_window(t.window, cx).deactivate_window();
    t.update(cx, |v, w, cx| {
        v.deliver_notification(hold_notif.clone(), w, cx);
    });
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "pr:acme/api#121".into(),
        action_id: Some("github".into()),
    });
    t.wait(cx, |v, _| {
        v.notifications
            .latest_entry()
            .is_some_and(|e| e.body.contains("https://github.com/acme/api/pull/121"))
    });
    t.update(cx, |v, _, _| {
        assert!(v.dialog == Some(Dialog::Settings));
        assert!(v.settings.as_ref().is_some_and(|s| s.is_dirty()));
    });
    assert!(cx.delivered_system_notifications().is_empty());

    // Clicking body / "Open in Riposte" while dirty Settings is open keeps Settings intact and
    // does not mutate board selection behind the modal.
    t.update(cx, |v, w, cx| {
        v.deliver_notification(hold_notif.clone(), w, cx);
    });
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "pr:acme/api#121".into(),
        action_id: Some("open".into()),
    });
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        assert!(v.dialog == Some(Dialog::Settings));
        assert!(v.settings.as_ref().is_some_and(|s| s.is_dirty()));
        v.act(super::Intent::Cancel, w, cx);
    });

    // Summary notification: "(Summary, github)" is ignored without dismissing; clicking Summary
    // clears blocking team filter and expanded terminal state.
    gpui_kit::VisualTestContext::from_window(t.window, cx).deactivate_window();
    let summary_notif = format_desktop_notification(
        &coalesce_alerts(
            &[
                AlertEvent::new_pr(api_key.clone(), "API-402", "Needs review", now),
                AlertEvent::new_pr(web_key.clone(), "WEB-311", "Needs review", now),
            ],
            false,
        )
        .unwrap(),
    );
    t.update(cx, |v, w, cx| {
        v.team = Some("WEB".into());
        v.expanded = true;
        v.deliver_notification(summary_notif, w, cx);
    });
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: riposte_core::alert::DESKTOP_SUMMARY_NOTIFICATION_TAG.into(),
        action_id: Some("github".into()),
    });
    t.draw(cx);
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: riposte_core::alert::DESKTOP_SUMMARY_NOTIFICATION_TAG.into(),
        action_id: None,
    });
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert_eq!(v.team, None);
        assert!(!v.expanded);
        assert_eq!(v.category, Some(AttentionGroup::NeedsYou));
    });
    assert!(cx.delivered_system_notifications().is_empty());

    // Auto-dismiss: when a PersonNeeded/New PR that started in NeedsYou leaves NeedsYou, its
    // notification dismisses; a New PR starting in Waiting and a Merged PR stay delivered.
    gpui_kit::VisualTestContext::from_window(t.window, cx).deactivate_window();
    let waiting_key = t.update(cx, |v, _, _| {
        v.snapshot
            .board
            .items
            .iter()
            .find(|i| i.group == AttentionGroup::Waiting)
            .expect("waiting demo PR")
            .key
            .clone()
    });
    let done_key = t.update(cx, |v, _, _| {
        v.snapshot
            .board
            .items
            .iter()
            .find(|i| i.group == AttentionGroup::DoneToday)
            .expect("merged demo PR")
            .key
            .clone()
    });
    let waiting_notif = format_desktop_notification(
        &coalesce_alerts(
            &[AlertEvent::new_pr(
                waiting_key.clone(),
                "Waiting PR",
                "Waiting",
                now,
            )],
            false,
        )
        .unwrap(),
    );
    let merged_notif = format_desktop_notification(
        &coalesce_alerts(
            &[AlertEvent::merged(
                done_key.clone(),
                "Merged PR",
                "Merged",
                Some(now),
                "abc",
                now,
            )],
            false,
        )
        .unwrap(),
    );
    let web_notif = format_desktop_notification(
        &coalesce_alerts(
            &[AlertEvent::new_pr(
                web_key.clone(),
                "WEB-311",
                "Needs your review",
                now,
            )],
            false,
        )
        .unwrap(),
    );
    t.update(cx, |v, w, cx| {
        v.deliver_notification(web_notif, w, cx);
        v.deliver_notification(waiting_notif, w, cx);
        v.deliver_notification(merged_notif, w, cx);
        let mut s = (*v.snapshot).clone();
        if let Some(item) = s.board.items.iter_mut().find(|i| i.key == web_key) {
            item.group = AttentionGroup::Waiting;
        }
        v.receive(Arc::new(s), w, cx);
    });
    let mut remaining_tags: Vec<String> = cx
        .delivered_system_notifications()
        .into_iter()
        .map(|n| n.tag.to_string())
        .collect();
    remaining_tags.sort();
    let mut expected_tags = vec![
        riposte_core::alert::desktop_notification_tag_for_pr(&waiting_key),
        riposte_core::alert::desktop_notification_tag_for_pr(&done_key),
    ];
    expected_tags.sort();
    assert_eq!(remaining_tags, expected_tags);

    // Focus suppression: delivering a notification while window_active is true is suppressed;
    // viewing a PR in Week does NOT dismiss it, while viewing it on Inbox DOES dismiss it.
    let waiting_tag = riposte_core::alert::desktop_notification_tag_for_pr(&waiting_key);
    t.update(cx, |v, w, cx| {
        v.window_active
            .store(true, std::sync::atomic::Ordering::Release);
        v.deliver_notification(hold_notif.clone(), w, cx);
    });
    assert!(
        !cx.delivered_system_notifications()
            .iter()
            .any(|n| n.tag.as_ref() == "pr:acme/api#121"),
        "active window must suppress late in-flight delivery"
    );
    t.update(cx, |v, w, cx| {
        v.week = true;
        v.selected = Some(waiting_key.clone());
        v.dismiss_selected_pr_notification(w, cx);
    });
    assert!(
        cx.delivered_system_notifications()
            .iter()
            .any(|n| n.tag.as_ref() == waiting_tag),
        "Week view must not dismiss obscured PR notification"
    );
    t.update(cx, |v, w, cx| {
        v.week = false;
        v.act(super::Intent::Select(waiting_key.clone()), w, cx);
    });
    assert!(
        !cx.delivered_system_notifications()
            .iter()
            .any(|n| n.tag.as_ref() == waiting_tag),
        "viewing PR in active Inbox must dismiss its notification"
    );
}

#[gpui_kit::test]
fn demo_mode_never_posts_or_handles_os_notifications(cx: &mut TestAppContext) {
    use gpui_kit::SystemNotificationResponse;
    use riposte_core::alert::{AlertEvent, coalesce_alerts, format_desktop_notification};

    let t = TestInbox::new(cx);
    let notif = format_desktop_notification(
        &coalesce_alerts(
            &[AlertEvent::new_pr(
                riposte_core::pull::PrKey::parse("acme/api#121").unwrap(),
                "API-402",
                "Needs your review",
                jiff::Timestamp::UNIX_EPOCH,
            )],
            false,
        )
        .unwrap(),
    );
    t.update(cx, |v, w, cx| {
        assert!(!v.allow_system_notifications);
        v.deliver_notification(notif, w, cx);
        v.week = true;
        v.handle_notification_response(
            SystemNotificationResponse {
                tag: "pr:acme/api#121".into(),
                action_id: None,
            },
            w,
            cx,
        );
        assert!(v.week, "demo mode must ignore notification responses");
    });
    assert!(cx.shown_system_notifications().is_empty());
    assert!(cx.delivered_system_notifications().is_empty());
}

#[test]
fn native_previews_only_expand_for_a_leading_pr_identifier() {
    use super::notifications::to_gpui_notification;
    use riposte_core::alert::{
        AlertEvent, coalesce_alerts, format_agent_desktop_notification, format_desktop_notification,
    };

    let identifier = format!("{}#12345", "a".repeat(85));
    let key = super::PrKey::parse(&format!("acme/{identifier}")).unwrap();
    let agent = format_agent_desktop_notification(&key, "Claude", &"x".repeat(140));
    assert_eq!(
        to_gpui_notification(&agent).body.as_ref(),
        format!("{}…", "x".repeat(79))
    );

    let event = AlertEvent::new_pr(
        key,
        "Add search",
        "Needs review",
        jiff::Timestamp::UNIX_EPOCH,
    );
    let alert = coalesce_alerts(&[event], false).unwrap();
    let pr = format_desktop_notification(&alert);
    assert_eq!(
        to_gpui_notification(&pr).body.as_ref(),
        format!("{identifier}…")
    );
}

#[gpui_kit::test]
fn notification_previews_preserve_context_in_history(cx: &mut TestAppContext) {
    use super::notifications::{NotificationTone, to_gpui_notification};
    use riposte_core::alert::format_agent_desktop_notification;

    let t = TestInbox::new(cx);
    t.update(cx, |v, w, cx| {
        let key = v.selected.clone().unwrap();
        let body = format!("Tests passed on v1.2.3. {}", "日本語 🚀 ".repeat(20));
        let native = format_agent_desktop_notification(&key, "Claude", &body);
        let banner = to_gpui_notification(&native);
        assert!(banner.body.ends_with('…'));
        assert!(riposte_core::clean::display_width(&banner.body) <= 80);
        let parsed =
            super::terminal::parse_terminal_notification("Claude", Some(&key), "", &body).unwrap();
        v.push_agent_notification(key.clone(), parsed, w, cx);
        let entry = v.notifications.latest_entry().unwrap();
        let text = entry.display_text();
        assert_eq!(text.headline, "Tests passed on v1.2.3.");
        assert_eq!(text.detail, "日本語 🚀 ".repeat(20).trim_end());

        let parsed = super::terminal::parse_terminal_notification(
            "Claude",
            Some(&key),
            "",
            "1. Fixed clippy warning\n2. Pushed commit",
        )
        .unwrap();
        v.push_agent_notification(key, parsed, w, cx);
        let text = v.notifications.latest_entry().unwrap().display_text();
        assert_eq!(text.headline, "1. Fixed clippy warning");
        assert_eq!(text.detail, "2. Pushed commit");

        v.push_feedback(
            "1. Fixed issue 42. Tests passed.",
            NotificationTone::Info,
            cx,
        );
        let text = v.notifications.latest_entry().unwrap().display_text();
        assert_eq!(text.headline, "1. Fixed issue 42.");
        assert_eq!(text.detail, "Tests passed.");

        v.push_feedback("Decision sent to Claude.", NotificationTone::Info, cx);
        let text = v.notifications.latest_entry().unwrap().display_text();
        assert_eq!(text.headline, "Decision sent to Claude.");
        assert!(text.detail.is_empty());
    });
}

#[gpui_kit::test]
fn floating_toasts_keep_toolbar_pinned_and_center_syncs_os_dismissals(cx: &mut TestAppContext) {
    use super::notifications::{NotificationCategory, NotificationFilter};
    use gpui_kit::SystemNotificationResponse;
    use riposte_app::backend::AlertFeedItem;
    use riposte_app::config::AgentMessageAlerts;
    use riposte_core::agent::AgentProvider;
    use riposte_core::alert::{
        AlertEvent, PersonNeededKind, coalesce_alerts, format_desktop_notification,
    };

    let t = TestInbox::new(cx);
    let now = jiff::Timestamp::now();
    let api_key = super::PrKey::parse("acme/api#121").unwrap();
    let web_key = super::PrKey::parse("acme/web-app#95").unwrap();

    // Baseline toolbar top y = 0 before any toast appears.
    t.draw(cx);
    let baseline_header_y = t.update(cx, |_, w, _| {
        w.try_find("toolbar-header")
            .expect("toolbar header")
            .bounds()
            .origin
            .y
    });

    // Activate window first so activation callbacks settle before the focused terminal event.
    t.update(cx, |v, w, _| {
        w.activate_window();
        v.window_active
            .store(true, std::sync::atomic::Ordering::Release);
    });
    t.draw(cx);

    // Emit a focused agent terminal notification with noisy provider/slash-command title.
    let target = t.update(cx, |v, _, _| {
        let session = v.current().unwrap().session.as_ref().unwrap();
        super::SessionTarget {
            pr_key: session.session.pr_key.clone(),
            session_id: session.session.session_id.clone(),
        }
    });
    t.update(cx, |v, w, cx| {
        v.terminal_notification(
            &target,
            "Claude Code · /defend acme/web-app#95",
            "Checks passed and #95 is ready to merge. Waiting on your go-ahead.",
            w,
            cx,
        );
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        let after_header_y = w
            .try_find("toolbar-header")
            .expect("toolbar header")
            .bounds()
            .origin
            .y;
        assert_eq!(
            baseline_header_y, after_header_y,
            "floating toast must never shift the fixed toolbar vertically"
        );
        assert!(w.try_find("toast-overlay").is_some());
        assert!(w.try_find("notification-badge").is_some());
        let entry = v.notifications.latest_entry().unwrap();
        assert_eq!(entry.title, "Claude");
        let text = entry.display_text();
        assert_eq!(text.headline, "Checks passed and #95 is ready to merge.");
        assert_eq!(text.provider, Some("Claude"));
        assert_eq!(text.detail, "Waiting on your go-ahead.");
        assert_eq!(entry.body, format!("{} {}", text.headline, text.detail));
        assert_eq!(entry.category, NotificationCategory::Agent);
    });

    // Deliver an unfocused PR alert + matching alert_feed item: merged into 1 entry with OS sync.
    gpui_kit::VisualTestContext::from_window(t.window, cx).deactivate_window();
    let pr_event = AlertEvent::person_needed(
        api_key.clone(),
        "API-402",
        "Claude asks to approve",
        "hold-sync",
        AgentProvider::Claude,
        PersonNeededKind::Hold {
            hold_id: "hold-sync".to_owned(),
            revision: 1,
            action_kind: riposte_core::agent::HoldActionKind::Approve,
        },
        now,
    );
    let pr_notif = format_desktop_notification(
        &coalesce_alerts(std::slice::from_ref(&pr_event), false).unwrap(),
    );
    t.update(cx, |v, w, cx| {
        v.allow_system_notifications = true;
        v.window_active
            .store(false, std::sync::atomic::Ordering::Release);
        v.deliver_notification(pr_notif, w, cx);
        let mut s = (*v.snapshot).clone();
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 1,
            batch_id: 0,
            event: pr_event.clone(),
            recorded_at: now,
        });
        v.receive(Arc::new(s), w, cx);
    });
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    t.update(cx, |v, _, _| {
        let pr_entries: Vec<_> = v
            .notifications
            .entries()
            .iter()
            .filter(|e| e.pr_key.as_ref() == Some(&api_key))
            .collect();
        assert_eq!(
            pr_entries.len(),
            1,
            "OS delivery and alert_feed must merge into a single Notification Center entry"
        );
        assert_eq!(pr_entries[0].os_tag.as_deref(), Some("pr:acme/api#121"));
    });

    // Open Notification Center via toolbar Bell button: marks entries read, shows filters.
    t.click(cx, "Notifications");
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::Notices));
        assert_eq!(v.notifications.unread_count(), 0);
        assert!(w.try_find("notification-center").is_some());
        assert!(w.try_find("toast-overlay").is_none());
    });

    // Filter tabs isolate Pull requests vs Agents.
    t.click(cx, "notif-filter-Pull requests");
    t.update(cx, |v, _, _| {
        assert_eq!(v.notifications.filter, NotificationFilter::PullRequests);
        assert_eq!(v.notifications.filtered_entries().len(), 1);
        assert_eq!(
            v.notifications.filtered_entries()[0].pr_key.as_ref(),
            Some(&api_key)
        );
    });
    t.click(cx, "notif-filter-Agents");
    t.update(cx, |v, _, _| {
        assert_eq!(v.notifications.filter, NotificationFilter::Agents);
        assert_eq!(v.notifications.filtered_entries().len(), 1);
        assert_eq!(
            v.notifications.filtered_entries()[0].pr_key.as_ref(),
            Some(&web_key)
        );
    });
    t.click(cx, "notif-filter-All");

    // Removing the synced PR item dismisses its OS notification too.
    let api_entry_id = t.update(cx, |v, _, _| {
        v.notifications
            .entries()
            .iter()
            .find(|e| e.pr_key.as_ref() == Some(&api_key))
            .unwrap()
            .id
    });
    t.update(cx, |v, w, cx| {
        v.act(super::Intent::RemoveNotification(api_entry_id), w, cx);
    });
    assert!(
        cx.delivered_system_notifications().is_empty(),
        "removing a Notification Center item must dismiss its synced OS notification"
    );

    // Clear all removes all remaining entries.
    t.click(cx, "Clear all");
    t.update(cx, |v, _, _| {
        assert!(v.notifications.entries().is_empty());
    });

    // Settings link inside Notification Center jumps straight to Settings -> Notifications.
    t.click(cx, "Notification settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::Settings));
        assert!(w.try_find("toggle-in_app").is_some());
        assert!(w.try_find("setting-4-In-app & OS").is_some());
    });
    t.click(cx, "Cancel");

    // Agent terminal routing: agent_messages = "all" posts OS notification when unfocused,
    // and clicking that OS notification opens the PR and un-collapses the terminal.
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.config.alerts.agent_messages = AgentMessageAlerts::All;
        s.config.alerts.sound = false;
        v.receive(Arc::new(s), w, cx);
        v.collapsed = true;
        v.selected = Some(api_key.clone());
        v.window_active
            .store(false, std::sync::atomic::Ordering::Release);
        v.terminal_notification(&target, "Done", "Ready for your review", w, cx);
    });
    let agent_tag = riposte_core::alert::desktop_notification_tag_for_agent(&web_key);
    assert!(
        cx.delivered_system_notifications()
            .iter()
            .any(|n| n.tag.as_ref() == agent_tag),
        "agent_messages = all must deliver OS notification while unfocused"
    );
    t.update(cx, |v, w, cx| {
        v.handle_notification_response(
            SystemNotificationResponse {
                tag: agent_tag.clone().into(),
                action_id: None,
            },
            w,
            cx,
        );
    });
    t.update(cx, |v, _, _| {
        assert_eq!(v.selected.as_ref(), Some(&web_key));
        assert!(
            !v.collapsed,
            "clicking agent OS notification must un-collapse embedded terminal"
        );
    });
    assert!(cx.delivered_system_notifications().is_empty());

    // in_app = false suppresses popups while still recording Notification Center history & unread;
    // agent_messages = off ignores terminal notifications completely.
    t.update(cx, |v, w, cx| {
        w.activate_window();
        v.window_active
            .store(true, std::sync::atomic::Ordering::Release);
        v.clear_all_notifications(cx);
        let mut s = (*v.snapshot).clone();
        s.config.alerts.in_app = false;
        s.config.alerts.agent_messages = AgentMessageAlerts::InApp;
        v.receive(Arc::new(s), w, cx);
        v.terminal_notification(&target, "Build", "Finished cleanly", w, cx);
        assert_eq!(v.notifications.entries().len(), 1);
        assert!(!v.notifications.has_visible_toasts());
        assert_eq!(v.notifications.unread_count(), 1);

        let mut s = (*v.snapshot).clone();
        s.config.alerts.agent_messages = AgentMessageAlerts::Off;
        v.receive(Arc::new(s), w, cx);
        v.terminal_notification(&target, "Build", "Ignored message", w, cx);
        assert_eq!(v.notifications.entries().len(), 1);
    });
}

#[gpui_kit::test]
fn settings_notifications_page_edits_preferences_and_clears_quiet_hours(cx: &mut TestAppContext) {
    use riposte_app::config::AgentMessageAlerts;

    let t = TestInbox::new(cx);
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.click(cx, "settings-Notifications");
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert!(w.try_find("toggle-notify").is_some());
        assert!(w.try_find("toggle-sound").is_some());
        assert!(w.try_find("toggle-in_app").is_some());
        assert!(w.try_find("setting-3").is_some(), "popup duration input");
        assert!(w.try_find("setting-4-Off").is_some());
        assert!(w.try_find("setting-4-In-app").is_some());
        assert!(w.try_find("setting-4-In-app & OS").is_some());
        assert!(w.try_find("setting-5").is_some(), "quiet hours input");
        assert!(w.try_find("toggle-phone").is_some());
    });

    // Invalid toast duration (2s) blocks save.
    t.update(cx, |v, w, cx| {
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "alerts",
                "toast_duration",
                "2s".into(),
            )),
            w,
            cx,
        );
        v.settings_action(super::settings::Action::Save, w, cx);
        assert!(v.dialog == Some(Dialog::Settings));
    });

    // Save valid preferences including stay, agent_messages = "all", in_app = false, quiet hours.
    t.update(cx, |v, w, cx| {
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Toggle(
                "alerts", "in_app", false,
            )),
            w,
            cx,
        );
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "alerts",
                "toast_duration",
                "stay".into(),
            )),
            w,
            cx,
        );
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "alerts",
                "agent_messages",
                "all".into(),
            )),
            w,
            cx,
        );
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::OptionalText(
                "alerts",
                "quiet",
                "22:00-08:00".into(),
            )),
            w,
            cx,
        );
        v.settings_action(super::settings::Action::Save, w, cx);
    });
    t.wait(cx, |v, _| v.dialog.is_none());
    t.update(cx, |v, _, _| {
        assert!(!v.snapshot.config.alerts.in_app);
        assert_eq!(v.snapshot.config.alerts.toast_duration_secs, None);
        assert_eq!(
            v.snapshot.config.alerts.agent_messages,
            AgentMessageAlerts::All
        );
        assert!(v.snapshot.config.alerts.quiet.is_some());
    });

    // Reopen Notifications settings and clear quiet hours to blank -> removes key cleanly.
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.click(cx, "settings-Notifications");
    t.update(cx, |v, w, cx| {
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::Text(
                "alerts",
                "toast_duration",
                "15s".into(),
            )),
            w,
            cx,
        );
        v.settings_action(
            super::settings::Action::Change(riposte_app::settings::Edit::OptionalText(
                "alerts",
                "quiet",
                String::new(),
            )),
            w,
            cx,
        );
        v.settings_action(super::settings::Action::Save, w, cx);
    });
    t.wait(cx, |v, _| v.dialog.is_none());
    t.update(cx, |v, _, _| {
        assert_eq!(v.snapshot.config.alerts.toast_duration_secs, Some(15));
        assert!(v.snapshot.config.alerts.quiet.is_none());
    });
}

#[gpui_kit::test]
fn toast_auto_hide_respects_duration_and_stay_and_open_pr_navigates(cx: &mut TestAppContext) {
    use riposte_app::backend::AlertFeedItem;
    use riposte_core::agent::{AgentProvider, HoldActionKind};
    use riposte_core::alert::{AlertEvent, PersonNeededKind};

    let t = TestInbox::new(cx);
    let now = jiff::Timestamp::now();
    let api_key = super::PrKey::parse("acme/api#121").unwrap();

    // Activate window on acme/web-app#95 so a focused alert for acme/api#121 pops a toast.
    t.update(cx, |v, w, _| {
        w.activate_window();
        v.window_active
            .store(true, std::sync::atomic::Ordering::Release);
    });
    t.draw(cx);

    // 1. Auto-hide after configured 3s toast_duration while preserving Notification Center history.
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.config.alerts.toast_duration_secs = Some(3);
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 1,
            batch_id: 1,
            event: AlertEvent::person_needed(
                api_key.clone(),
                "API-402",
                "Claude asks to approve",
                "hold-auto-hide",
                AgentProvider::Claude,
                PersonNeededKind::Hold {
                    hold_id: "hold-auto-hide".to_owned(),
                    revision: 1,
                    action_kind: HoldActionKind::Approve,
                },
                now,
            ),
            recorded_at: now,
        });
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(v.notifications.has_visible_toasts());
        assert_eq!(v.notifications.unread_count(), 1);
        assert!(w.try_find("toast-overlay").is_some());
    });

    cx.background_executor.advance_clock(Duration::from_secs(4));
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(
            !v.notifications.has_visible_toasts(),
            "floating toast must auto-hide after toast_duration"
        );
        assert!(w.try_find("toast-overlay").is_none());
        assert_eq!(
            v.notifications.entries().len(),
            1,
            "auto-hidden toast must remain in Notification Center history"
        );
        assert_eq!(
            v.notifications.unread_count(),
            1,
            "auto-hidden toast must keep unread count until opened or viewed"
        );
    });

    // 2. toast_duration = None ("stay") keeps floating toast visible and Open PR navigates to it.
    t.update(cx, |v, w, cx| {
        v.clear_all_notifications(cx);
        let mut s = (*v.snapshot).clone();
        s.config.alerts.toast_duration_secs = None;
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 2,
            batch_id: 2,
            event: AlertEvent::person_needed(
                api_key.clone(),
                "API-402",
                "Claude needs your input",
                "q-stay",
                AgentProvider::Claude,
                PersonNeededKind::Question {
                    question_id: "q-stay".to_owned(),
                    revision: 1,
                },
                now,
            ),
            recorded_at: now,
        });
        v.receive(Arc::new(s), w, cx);
    });
    cx.background_executor
        .advance_clock(Duration::from_secs(60));
    t.draw(cx);
    let toast_id = t.update(cx, |v, w, _| {
        assert!(
            v.notifications.has_visible_toasts(),
            "toast_duration = stay must never auto-hide"
        );
        assert!(w.try_find("toast-overlay").is_some());
        v.notifications.latest_entry().unwrap().id
    });

    t.update(cx, |v, w, cx| {
        v.act(
            super::Intent::OpenNotificationPr(toast_id, api_key.clone()),
            w,
            cx,
        );
    });
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert_eq!(v.selected.as_ref(), Some(&api_key));
        assert!(!v.notifications.has_visible_toasts());
        assert_eq!(v.notifications.unread_count(), 0);
    });

    // 3. Repeat alert on the same PR with a new dedup_key marks unread & surfaces a toast again,
    //    and a live switch to toast_duration = "stay" stops an in-flight auto-hide timer.
    let web_key = super::PrKey::parse("acme/web-app#95").unwrap();
    t.update(cx, |v, w, cx| {
        v.act(super::Intent::Select(web_key.clone()), w, cx);
        let mut s = (*v.snapshot).clone();
        s.config.alerts.toast_duration_secs = Some(3);
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 3,
            batch_id: 3,
            event: AlertEvent::person_needed(
                api_key.clone(),
                "API-402",
                "Claude needs your input",
                "q-round-2",
                AgentProvider::Claude,
                PersonNeededKind::Question {
                    question_id: "q-round-2".to_owned(),
                    revision: 2,
                },
                now,
            ),
            recorded_at: now,
        });
        v.receive(Arc::new(s), w, cx);
    });
    t.update(cx, |v, w, cx| {
        assert_eq!(v.notifications.unread_count(), 1);
        assert!(v.notifications.has_visible_toasts());
        let mut s = (*v.snapshot).clone();
        s.config.alerts.toast_duration_secs = None;
        v.receive(Arc::new(s), w, cx);
    });
    cx.background_executor
        .advance_clock(Duration::from_secs(10));
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(
            v.notifications.has_visible_toasts(),
            "switching to stay must prevent already-scheduled timers from hiding visible toasts"
        );
    });

    // 4. Agent terminal toast on the selected PR survives routine PR selection/refresh until the
    //    terminal itself is focused; pinned update toast never blocks Escape -> auto_exposure;
    //    and modal dialogs occlude the toolbar with a scrim.
    let target = t.update(cx, |v, _, _| {
        let session = v.current().unwrap().session.as_ref().unwrap();
        super::SessionTarget {
            pr_key: session.session.pr_key.clone(),
            session_id: session.session.session_id.clone(),
        }
    });
    t.update(cx, |v, w, cx| {
        v.clear_all_notifications(cx);
        v.terminal_notification(&target, "Build", "All green", w, cx);
        v.dismiss_selected_pr_notification(w, cx);
        assert!(
            v.notifications.has_visible_toasts(),
            "routine PR view must not wipe unfocused terminal agent toast"
        );
        v.dismiss_agent_notifications_for_pr(&web_key, cx);
        assert!(!v.notifications.has_visible_toasts());
    });

    t.update(cx, |v, _, cx| {
        v.push_update_notification(
            riposte_core::version::ReleaseVersion::parse("0.9.0").unwrap(),
            cx,
        );
    });
    t.client.set_auto_exposure(Some(AutoExposureSnapshot {
        exposure_id: 99,
        newly_exposed_teams: vec!["WEB".to_owned()],
        newly_exposed_repos: vec![],
    }));
    t.wait(cx, |v, _| v.snapshot.config.auto_exposure.is_some());
    t.keys(cx, "escape");
    t.update(cx, |v, _, _| {
        assert!(
            v.dialog == Some(Dialog::Notices),
            "pinned update toast must not block Escape from opening auto_exposure notices"
        );
    });
    t.keys(cx, "escape");
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert!(
            w.try_find("toolbar-modal-scrim").is_some(),
            "non-Notices modals must occlude the fixed toolbar"
        );
    });
}

#[gpui_kit::test]
#[allow(clippy::too_many_lines)]
fn review_regressions_repeat_permission_priority_layout_and_filter_sync(cx: &mut TestAppContext) {
    use super::notifications::{NotificationFilter, NotificationTone};
    use riposte_app::backend::AlertFeedItem;
    use riposte_core::agent::AgentProvider;
    use riposte_core::alert::{
        AlertEvent, PersonNeededKind, coalesce_alerts, format_desktop_notification,
    };

    let t = TestInbox::new(cx);
    let now = jiff::Timestamp::now();
    let api_key = super::PrKey::parse("acme/api#121").unwrap();
    let web_key = super::PrKey::parse("acme/web-app#95").unwrap();

    // 1. [P1] Repeated permission request for the same session alerts again after OS delivery + Clear all.
    let perm_event = AlertEvent::person_needed(
        api_key.clone(),
        "API-402",
        "Claude needs permission",
        "sess-repeat",
        AgentProvider::Claude,
        PersonNeededKind::Permission,
        now,
    );
    let mut first_alert = coalesce_alerts(std::slice::from_ref(&perm_event), false).unwrap();
    first_alert.claim_id = Some(1);
    let first_os = format_desktop_notification(&first_alert);
    t.update(cx, |v, w, cx| {
        v.allow_system_notifications = true;
        v.window_active
            .store(false, std::sync::atomic::Ordering::Release);
        v.deliver_notification(first_os, w, cx);
        v.clear_all_notifications(cx);
    });
    t.update(cx, |v, w, _| {
        w.activate_window();
        v.window_active
            .store(true, std::sync::atomic::Ordering::Release);
    });
    t.draw(cx);
    // Focus on web-app#95, then a second resolved-and-retriggered permission request arrives (batch 2).
    t.update(cx, |v, w, cx| {
        v.act(super::Intent::Select(web_key.clone()), w, cx);
        let mut s = (*v.snapshot).clone();
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 2,
            batch_id: 2,
            event: perm_event.clone(),
            recorded_at: now,
        });
        v.receive(Arc::new(s), w, cx);
    });
    t.update(cx, |v, _, _| {
        assert_eq!(
            v.notifications.entries().len(),
            1,
            "second permission request must surface after Clear all"
        );
        assert_eq!(v.notifications.unread_count(), 1);
        assert!(v.notifications.has_visible_toasts());
    });

    // 2. [P2] PersonNeeded + New for the same PR in one batch keeps PersonNeeded title (never overwritten).
    t.update(cx, |v, w, cx| {
        v.clear_all_notifications(cx);
        let mut s = (*v.snapshot).clone();
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 3,
            batch_id: 3,
            event: perm_event.clone(),
            recorded_at: now,
        });
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 4,
            batch_id: 3,
            event: AlertEvent::new_pr(api_key.clone(), "API-402", "Needs review", now),
            recorded_at: now,
        });
        v.receive(Arc::new(s), w, cx);
    });
    t.update(cx, |v, _, _| {
        let entry = v.notifications.latest_entry().expect("coalesced PR entry");
        assert_eq!(entry.title, "Claude needs permission");
        assert_eq!(entry.body, "api#121 · API-402");
        assert_eq!(entry.display_text().detail, "API-402");
    });

    // 3. [P2] Regaining focus on Week dismisses OS summary banner while keeping unseen PRs unread.
    gpui_kit::VisualTestContext::from_window(t.window, cx).deactivate_window();
    let summary_notif = format_desktop_notification(
        &coalesce_alerts(
            &[
                AlertEvent::new_pr(api_key.clone(), "API-402", "Needs review", now),
                AlertEvent::new_pr(web_key.clone(), "WEB-311", "Needs review", now),
            ],
            false,
        )
        .unwrap(),
    );
    t.update(cx, |v, w, cx| {
        v.clear_all_notifications(cx);
        v.week = true;
        v.window_active
            .store(false, std::sync::atomic::Ordering::Release);
        v.deliver_notification(summary_notif, w, cx);
        let mut s = (*v.snapshot).clone();
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 5,
            batch_id: 4,
            event: AlertEvent::new_pr(api_key.clone(), "API-402", "Needs review", now),
            recorded_at: now,
        });
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 6,
            batch_id: 4,
            event: AlertEvent::new_pr(web_key.clone(), "WEB-311", "Needs review", now),
            recorded_at: now,
        });
        v.receive(Arc::new(s), w, cx);
    });
    t.update(cx, |v, _, _| assert_eq!(v.notifications.unread_count(), 2));
    t.update(cx, |v, w, cx| {
        w.activate_window();
        v.window_active
            .store(true, std::sync::atomic::Ordering::Release);
        v.dismiss_notifications_on_focus(cx);
    });
    assert!(cx.delivered_system_notifications().is_empty());
    t.update(cx, |v, _, _| {
        assert_eq!(
            v.notifications.unread_count(),
            2,
            "regaining focus while Week is open must keep unseen PRs unread"
        );
        v.week = false;
    });

    // 4. [P2] in_app = false suppresses app feedback, app notifications, and pinned release toasts.
    t.update(cx, |v, w, cx| {
        v.clear_all_notifications(cx);
        let mut s = (*v.snapshot).clone();
        s.config.alerts.in_app = false;
        v.receive(Arc::new(s), w, cx);
        v.push_feedback("Action done", NotificationTone::Info, cx);
        v.push_app_notification(
            "Linked",
            "Folder linked",
            NotificationTone::Success,
            None,
            cx,
        );
        v.push_update_notification(
            riposte_core::version::ReleaseVersion::parse("0.9.0").unwrap(),
            cx,
        );
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(
            w.try_find("toast-overlay").is_none(),
            "in_app = false must suppress all floating toasts including feedback and updates"
        );
        assert_eq!(v.notifications.entries().len(), 3);
    });

    // Restore in_app = true for layout & modal tests.
    t.update(cx, |v, w, cx| {
        v.clear_all_notifications(cx);
        let mut s = (*v.snapshot).clone();
        s.config.alerts.in_app = true;
        v.receive(Arc::new(s), w, cx);
    });

    // 5. [P2 · Design] Compact 960x680: pinned release toast must NOT intercept Settings Save changes.
    cx.simulate_window_resize(t.window, size(px(960.), px(680.)));
    t.draw(cx);
    t.click(cx, "Settings");
    t.wait(cx, |v, _| v.settings.is_some());
    t.click(cx, "settings-Notifications");
    t.click(cx, "toggle-sound");
    t.update(cx, |v, _, cx| {
        v.update_dismissed = false;
        v.push_update_notification(
            riposte_core::version::ReleaseVersion::parse("0.9.1").unwrap(),
            cx,
        );
    });
    t.draw(cx);
    t.click(cx, "Save changes");
    t.wait(cx, |v, _| v.dialog.is_none());

    // 6. [P2 · Design] Compact 960x680: 3 long 320-char agent messages stay below toolbar & bell stays clickable.
    let target = t.update(cx, |v, _, _| {
        let session = v.current().unwrap().session.as_ref().unwrap();
        super::SessionTarget {
            pr_key: session.session.pr_key.clone(),
            session_id: session.session.session_id.clone(),
        }
    });
    t.update(cx, |v, w, cx| {
        v.clear_all_notifications(cx);
        for i in 1..=3 {
            let long_body = format!("Message {i}: {}", "word ".repeat(65));
            v.terminal_notification(&target, &format!("Run {i}"), &long_body, w, cx);
        }
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        let header_bottom = {
            let b = w.find("toolbar-header").bounds();
            b.origin.y + b.size.height
        };
        let overlay = w.find("toast-overlay").bounds();
        assert!(overlay.origin.y >= w.find("Pick agent").bounds().bottom());
        assert!(overlay.origin.y >= header_bottom);
        assert!(overlay.origin.y < header_bottom + px(80.));
        assert_eq!(overlay.right(), w.viewport_size().width - px(16.));
        assert!(overlay.size.height <= px(3. * 80.));
    });
    // Bell must still receive clicks cleanly (never intercepted by the toast stack).
    t.click(cx, "Notifications");
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::Notices));
        let close = w.find("Close notifications");
        assert_eq!(close.role(), Some(gpui_kit::Role::Button));
        assert_eq!(close.label(), Some("Close notifications"));
        assert_eq!(close.bounds().size, size(px(28.), px(28.)));
    });
    t.click(cx, "Close notifications");

    // 7. [P2 · Design] Long 45-char repo + 5-digit PR preserves full 22x22 hit area for dismiss/remove X.
    let long_pr =
        super::PrKey::parse("acme/very-long-repository-name-with-forty-five-ch#12345").unwrap();
    let long_id = t.update(cx, |v, _, cx| {
        v.clear_all_notifications(cx);
        v.push_app_notification(
            "Claude asks to approve",
            "Long repo PR check",
            NotificationTone::Attention,
            Some(long_pr.clone()),
            cx,
        );
        v.notifications.latest_entry().unwrap().id
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        let card = w.find(format!("toast-card-{long_id}")).bounds();
        let close = w.find(format!("toast-dismiss-{long_id}")).bounds();
        assert!(
            close.size.width >= px(20.),
            "toast dismiss X width must stay >= 20px, got {:?}",
            close.size.width
        );
        assert!(
            close.origin.x + close.size.width <= card.origin.x + card.size.width + px(1.),
            "toast dismiss X must stay inside card right edge"
        );
    });
    t.click(cx, "Notifications");
    t.draw(cx);
    t.update(cx, |_, w, _| {
        let row = w.find(format!("notif-row-{long_id}")).bounds();
        let remove = w.find(format!("notif-remove-{long_id}")).bounds();
        assert!(
            remove.size.width >= px(20.),
            "history remove X width must stay >= 20px, got {:?}",
            remove.size.width
        );
        assert!(
            remove.origin.x + remove.size.width <= row.origin.x + row.size.width + px(1.),
            "history remove X must stay inside row right edge"
        );
    });

    // 8. [P2 · Design] Filter resets to All on bell open; hidden-tab PRs stay unread with tab badge.
    t.click(cx, "notif-filter-Agents");
    t.update(cx, |v, _, _| {
        assert_eq!(v.notifications.filter, NotificationFilter::Agents);
    });
    t.click(cx, "Close notifications");
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 7,
            batch_id: 5,
            event: AlertEvent::new_pr(api_key.clone(), "API-402", "Fresh review", now),
            recorded_at: now,
        });
        v.receive(Arc::new(s), w, cx);
    });
    t.click(cx, "Notifications");
    t.update(cx, |v, _, _| {
        assert_eq!(
            v.notifications.filter,
            NotificationFilter::All,
            "opening Notifications must reset filter to All so unread PR alerts are visible"
        );
    });
    // Switch to Agents while popover stays open, then receive a PR alert -> stays unread with tab badge.
    t.click(cx, "notif-filter-Agents");
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.alerts.alert_feed.push(AlertFeedItem {
            seq: 8,
            batch_id: 6,
            event: AlertEvent::person_needed(
                api_key.clone(),
                "API-402",
                "Claude needs your input",
                "sess-hidden-tab",
                AgentProvider::Claude,
                PersonNeededKind::Question {
                    question_id: "q-hidden".to_owned(),
                    revision: 1,
                },
                now,
            ),
            recorded_at: now,
        });
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert_eq!(v.notifications.unread_count(), 1);
        assert!(w.try_find("notif-filter-unread-Pull requests").is_some());
    });
    t.click(cx, "notif-filter-Pull requests");
    t.update(cx, |v, _, _| assert_eq!(v.notifications.unread_count(), 0));

    // 9. [P3 · Design] Short auto_exposure + 15 history items acknowledges immediately on `y`.
    t.update(cx, |v, _, cx| {
        v.clear_all_notifications(cx);
        for i in 1..=15 {
            v.push_app_notification(
                format!("Event {i}"),
                format!("Detailed history entry number {i} that creates vertical scroll overflow."),
                NotificationTone::Info,
                None,
                cx,
            );
        }
    });
    t.client.set_auto_exposure(Some(AutoExposureSnapshot {
        exposure_id: 105,
        newly_exposed_teams: vec!["WEB".to_owned()],
        newly_exposed_repos: vec![],
    }));
    t.wait(cx, |v, _| v.snapshot.config.auto_exposure.is_some());
    t.draw(cx);
    t.keys(cx, "y");
    t.wait(cx, |v, _| {
        v.dialog.is_none() && v.snapshot.config.auto_exposure.is_none()
    });
}

#[gpui_kit::test]
fn ready_author_pr_exposes_direct_merge_callout_modal_stale_freeze_and_defend_fallback(
    cx: &mut TestAppContext,
) {
    use super::{Dialog, Intent};
    use riposte_core::agent::MergeMethod;

    let t = TestInbox::new(cx);
    // Stop the active demo Claude session on acme/web-app#95 so it becomes an idle ready-to-merge author PR.
    t.click(cx, "acme/web-app#95");
    t.keys(cx, "x y");
    t.wait(cx, |v, _| {
        v.current()
            .is_some_and(|d| d.pr_key.number() == 95 && d.session.is_none())
    });
    t.draw(cx);

    // 1. Primary Merge… callout appears alongside secondary Start Defend; Enter stays read-only.
    t.update(cx, |v, w, _| {
        assert!(w.try_find("direct-merge-callout").is_some());
        assert!(w.try_find("Merge…").is_some());
        assert!(w.try_find("Start Defend").is_some());
        assert!(matches!(v.pr_action(super::Binding::Main), Intent::Details));
    });
    t.keys(cx, "enter");
    t.update(cx, |v, _, _| {
        assert!(v.dialog.is_none());
        assert!(v.details_focus);
        assert!(v.current().unwrap().session.is_none());
    });

    // 2. Opening Merge… shows the Confirm merge modal with method selector, inert Enter, and y confirmation.
    t.click(cx, "Merge…");
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(matches!(
            &v.dialog,
            Some(Dialog::Merge {
                method: Some(MergeMethod::Squash),
                stale: false,
                ..
            })
        ));
        assert!(w.try_find("merge-target").is_some());
        assert!(w.try_find("merge-method-selector").is_some());
        assert!(w.try_find("Confirm merge").is_some());
        assert_action_row(w, &["Cancel", "Confirm merge"]);
        assert_eq!(w.find("dialog-close").bounds().size, size(px(32.), px(32.)));
    });

    // Plain Enter MUST NOT confirm a direct merge.
    t.keys(cx, "enter");
    t.update(cx, |v, _, _| {
        assert!(matches!(&v.dialog, Some(Dialog::Merge { .. })));
    });

    // Clicking Merge switches method cleanly; pressing `3` picks Rebase.
    t.click(cx, "Merge");
    t.update(cx, |v, _, _| {
        assert!(matches!(
            &v.dialog,
            Some(Dialog::Merge {
                method: Some(MergeMethod::Merge),
                ..
            })
        ));
    });
    t.keys(cx, "3");
    t.update(cx, |v, _, _| {
        assert!(matches!(
            &v.dialog,
            Some(Dialog::Merge {
                method: Some(MergeMethod::Rebase),
                ..
            })
        ));
    });

    // 3. Stale commit update freezes the open modal without auto-closing and disables Confirm merge.
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        let key = v.selected.clone().unwrap();
        s.pr_details.get_mut(&key).unwrap().pull_request.head_sha =
            "ffffffffffffffffffffffffffffffffffffffff".into();
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(matches!(&v.dialog, Some(Dialog::Merge { stale: true, .. })));
        assert!(w.try_find("Confirm merge").is_none());
    });

    // 4. Refused error state renders Start Defend fallback button even while frozen.
    t.update(cx, |v, _, cx| {
        if let Some(Dialog::Merge { error_fallback, .. }) = &mut v.dialog {
            *error_fallback = Some("Branch is out of date with main.".into());
        }
        v.dialog_feedback = Some("Branch is out of date with main.".into());
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert!(w.try_find("dialog-inline-feedback").is_some());
        let modal = w.within("dialog-card");
        let cancel = modal.find("Cancel").bounds();
        let defend = modal.find("Start Defend").bounds();
        assert_eq!(cancel.size.height, px(32.));
        assert_eq!(defend.size.height, px(32.));
        assert_eq!(cancel.origin.y, defend.origin.y);
    });
    t.keys(cx, "escape");

    // 5. Reopen via `M` shortcut on fresh demo state, confirm with `y`, and verify PR moves to Done today.
    t.update(cx, |v, w, cx| {
        let fresh = v.client.subscribe().borrow().clone();
        v.receive(fresh, w, cx);
    });
    t.draw(cx);
    t.keys(cx, "shift-m");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(matches!(
            &v.dialog,
            Some(Dialog::Merge {
                method: Some(MergeMethod::Squash),
                stale: false,
                ..
            })
        ));
    });
    t.keys(cx, "y");
    t.wait(cx, |v, _| {
        v.dialog.is_none()
            && v.snapshot
                .board
                .items
                .iter()
                .any(|i| i.key.number() == 95 && i.group == AttentionGroup::DoneToday)
    });

    // Verify Start Defend from fallback intent launches Defend cleanly on an idle author PR.
    t.click(cx, "category-Waiting");
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        let key = v.selected.clone().unwrap();
        v.act(Intent::FallbackDefendFromMerge(key), w, cx);
    });
    t.wait(cx, |v, _| {
        v.current()
            .and_then(|d| d.session.as_ref())
            .is_some_and(|s| s.session.role == riposte_core::agent::Role::Author)
    });
}

#[gpui_kit::test]
fn direct_merge_modal_blocks_cancel_and_method_change_while_pending_and_explains_offline_y(
    cx: &mut TestAppContext,
) {
    use super::{Dialog, Intent};
    use riposte_core::agent::MergeMethod;

    let t = TestInbox::new(cx);
    t.click(cx, "acme/web-app#95");
    t.keys(cx, "x y");
    t.wait(cx, |v, _| {
        v.current()
            .is_some_and(|d| d.pr_key.number() == 95 && d.session.is_none())
    });
    t.draw(cx);
    t.keys(cx, "shift-m");
    t.draw(cx);

    // 1. Pressing `y` while offline explains the offline block instead of "The decision changed".
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.refresh.offline_since = Some(s.captured_at);
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.keys(cx, "y");
    t.update(cx, |v, _, _| {
        assert!(matches!(&v.dialog, Some(Dialog::Merge { .. })));
        let msg = v
            .dialog_feedback
            .as_deref()
            .or_else(|| {
                v.notifications
                    .entries()
                    .last()
                    .map(|toast| toast.title.as_str())
            })
            .unwrap_or_default();
        assert!(
            msg.contains("Offline"),
            "expected offline feedback on y, got {msg:?}"
        );
    });

    // Restore online snapshot and simulate an in-flight merge for this PR.
    t.update(cx, |v, w, cx| {
        let fresh = v.client.subscribe().borrow().clone();
        v.receive(fresh, w, cx);
        let Some(Dialog::Merge {
            pr_key,
            head_sha,
            base_branch,
            method,
            ..
        }) = v.dialog.clone()
        else {
            panic!("expected Dialog::Merge");
        };
        v.pending
            .push(riposte_app::backend::UserAction::MergePullRequest {
                request: riposte_app::backend::DirectMergeRequest {
                    pr_key,
                    head_sha,
                    base_branch,
                    method,
                },
            });
        cx.notify();
    });
    t.draw(cx);

    // 2. While pending, merge progress spinner + status line render and Esc/Cancel + method switches are ignored.
    t.update(cx, |_, w, _| {
        assert!(w.try_find("merge-in-progress-button").is_some());
        assert!(w.try_find("merge-in-progress-status").is_some());
    });
    t.keys(cx, "escape");
    t.keys(cx, "2");
    t.update(cx, |v, w, cx| {
        v.act(Intent::SelectMergeMethod(MergeMethod::Rebase), w, cx);
        assert!(matches!(
            &v.dialog,
            Some(Dialog::Merge {
                method: Some(MergeMethod::Squash),
                ..
            })
        ));
    });
}

#[gpui_kit::test]
fn toolbar_logo_acts_as_back_and_refresh_button_animates_with_motion_respect(
    cx: &mut TestAppContext,
) {
    let t = TestInbox::new(cx);
    t.draw(cx);

    // 1. Clicking Riposte logo leaves Week and clears Details focus / active search (same as Esc).
    t.click(cx, "Week");
    t.draw(cx);
    t.update(cx, |v, _, _| assert!(v.week));
    t.click(cx, "Riposte");
    t.draw(cx);
    t.update(cx, |v, _, _| assert!(!v.week));

    t.update(cx, |v, w, cx| {
        v.act(super::Intent::Details, w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, _, _| assert!(v.details_focus));
    t.click(cx, "Riposte");
    t.draw(cx);
    t.update(cx, |v, _, _| assert!(!v.details_focus));

    t.update(cx, |v, w, cx| {
        v.query = "web-app".into();
        v.reselect(w, cx);
        cx.notify();
    });
    t.draw(cx);
    t.click(cx, "Riposte");
    t.draw(cx);
    t.update(cx, |v, _, _| assert!(v.query.is_empty()));

    // Focusing Search after saving an existing query and clearing the input restores it on Riposte click (matching Esc).
    t.update(cx, |v, w, cx| {
        v.query = "api".into();
        v.search.update(cx, |s, cx| s.set_value("api", w, cx));
        v.act(super::Intent::Search, w, cx);
        v.query.clear();
        v.search.update(cx, |s, cx| s.set_value("", w, cx));
    });
    t.draw(cx);
    t.click(cx, "Riposte");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert_eq!(v.query, "api");
    });
    // Clicking Riposte again on board with active query clears it cleanly.
    t.click(cx, "Riposte");
    t.draw(cx);
    t.update(cx, |v, _, _| assert!(v.query.is_empty()));

    // 2. Details PR link wraps tightly (does not stretch to touch Pick agent), toolbar controls
    //    align at 32px, and Refresh keeps a fixed 32x32 footprint (zero horizontal shift).
    let idle_refresh_bounds = t.update(cx, |_, w, _| {
        let link = w.find("Open in browser").bounds();
        let picker = w.find("Pick agent").bounds();
        assert!(
            link.right() + px(24.) < picker.origin.x,
            "PR link should tightly wrap slug + icon instead of stretching across header"
        );
        let switcher = w.find("view-switcher").bounds();
        let commands = w.find("Commands").bounds();
        let refresh = w.find("Refresh").bounds();
        assert_eq!(switcher.size.height, px(32.));
        assert_eq!(commands.size.height, px(32.));
        assert_eq!(refresh.size.height, px(32.));
        assert_eq!(refresh.size.width, px(32.));
        assert_eq!(switcher.origin.y, refresh.origin.y);
        assert_eq!(commands.origin.y, refresh.origin.y);
        assert!(w.try_find("refresh-sync-dot").is_none());
        assert!(w.try_find("refresh-status-dot").is_none());
        refresh
    });

    // 2b. Segmented Inbox | Week switcher switches directly, exposes tab selection ARIA state,
    //     clears `saved_search` so clicking Riposte from Week leaves Week cleanly preserving
    //     `query`, keeps an older ISO week intact when clicking active `Week`, and closes Notices
    //     when clicking the active segment.
    t.update(cx, |v, w, cx| {
        v.act(super::Intent::Search, w, cx);
        v.query = "api".into();
        v.search.update(cx, |s, cx| s.set_value("api", w, cx));
        assert!(v.saved_search.is_some());
    });
    t.draw(cx);
    t.click(cx, "Week");
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(v.week);
        assert!(v.saved_search.is_none());
        assert_eq!(w.find("Week").selected(), Some(true));
        assert_eq!(w.find("Inbox").selected(), Some(false));
    });
    // Clicking Riposte brand from Week exits Week cleanly and keeps the active query.
    t.click(cx, "Riposte");
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(!v.week);
        assert_eq!(v.query, "api");
        assert_eq!(w.find("Inbox").selected(), Some(true));
        assert_eq!(w.find("Week").selected(), Some(false));
    });
    // Clicking already-active Week while viewing an older ISO week must not reset to current week.
    t.click(cx, "Week");
    t.draw(cx);
    let older_week = t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.week.iso_week = "2026-W01".into();
        v.receive(Arc::new(s), w, cx);
        v.snapshot.week.iso_week.clone()
    });
    t.click(cx, "Week");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(v.week);
        assert_eq!(v.snapshot.week.iso_week, older_week);
    });
    t.click(cx, "Inbox");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(!v.week);
        assert_eq!(v.query, "api");
    });
    t.click(cx, "Notifications");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(matches!(v.dialog, Some(super::Dialog::Notices)))
    });
    t.click(cx, "Inbox");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(!v.week);
        assert!(v.dialog.is_none());
    });
    t.update(cx, |v, w, cx| {
        v.query.clear();
        v.search.update(cx, |s, cx| s.set_value("", w, cx));
    });
    t.draw(cx);

    // 3. Routine background auto-poll (and single-PR `force_pr: Some(...)` refreshes) show a quiet
    //    corner dot without spinning, keep Refresh fixed at 32x32, and keep "Refresh" in the ARIA
    //    label.
    t.update(cx, |v, w, cx| {
        assert!(v.refresh_icon_angle(cx).is_none());
        assert!(v.refresh_spin_task.is_none());
        assert_eq!(v.refresh_status_label(cx), "Demo mode · Refresh");
        assert_eq!(w.find("Refresh").label(), Some("Refresh · Demo mode"));
    });
    t.update(cx, |v, w, cx| {
        let pr_key = v.snapshot.board.items[0].key.clone();
        v.pending.push(super::UserAction::Refresh {
            force_pr: Some(pr_key),
        });
        let mut s = (*v.snapshot).clone();
        s.refresh.refreshing = true;
        s.config.motion = true;
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        assert!(!v.is_manual_refreshing());
        assert!(v.is_background_refreshing());
        assert!(!v.shows_manual_refresh_spinner());
        assert!(v.refresh_spin_task.is_none());
        assert!(v.refresh_icon_angle(cx).is_none());
        assert_eq!(v.refresh_status_label(cx), "Syncing in background…");
        assert_eq!(
            w.find("Refresh").label(),
            Some("Refresh · Syncing in background…")
        );
        assert!(w.try_find("refresh-sync-dot").is_some());
        assert!(w.try_find("refresh-status-dot").is_none());
        assert_eq!(w.find("Refresh").bounds(), idle_refresh_bounds);
    });

    // 4. Explicit manual refresh rotates the icon smoothly with motion enabled, clears the quiet
    //    dot, and keeps Refresh fixed at 32x32.
    t.update(cx, |v, _, cx| {
        v.pending.clear();
        v.pending
            .push(super::UserAction::Refresh { force_pr: None });
        v.sync_refresh_spin(cx);
        cx.notify();
    });
    t.draw(cx);
    let angle_a = t.update(cx, |v, w, cx| {
        assert!(v.shows_manual_refresh_spinner());
        assert!(v.refresh_spin_task.is_some());
        assert_eq!(v.refresh_status_label(cx), "Refreshing…");
        assert_eq!(w.find("Refresh").label(), Some("Refresh · Refreshing…"));
        assert!(w.try_find("refresh-sync-dot").is_none());
        assert!(w.try_find("refresh-status-dot").is_none());
        assert_eq!(w.find("Refresh").bounds(), idle_refresh_bounds);
        v.refresh_icon_angle(cx)
            .expect("refresh icon should rotate on manual refresh")
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(225));
    let angle_b = t.update(cx, |v, _, cx| {
        v.refresh_icon_angle(cx).expect("refresh angle advances")
    });
    assert_ne!(angle_a, angle_b);

    // 5. Background polls during signed-out, offline, and rate-limited states show the static
    //    haloed status dot without spinning and keep both Refresh and Notifications fixed at 32x32.
    //    Triggering an explicit manual retry in any of those states spins and reports "Retrying…".
    t.update(cx, |v, w, cx| {
        v.pending.clear();
        let mut s = (*v.snapshot).clone();
        s.refresh.refreshing = true;
        s.refresh.signed_out = true;
        s.config.motion = true;
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        assert!(v.refresh_icon_angle(cx).is_none());
        assert!(v.refresh_spin_task.is_none());
        assert_eq!(v.refresh_status_label(cx), "Signed out — click to retry");
        assert!(w.try_find("refresh-status-dot").is_some());
        assert!(w.try_find("refresh-sync-dot").is_none());
        assert!(w.try_find("notification-alert-dot").is_some());
        assert_eq!(
            w.find("Notifications").bounds().size,
            size(px(32.), px(32.))
        );
        assert_eq!(w.find("Refresh").bounds(), idle_refresh_bounds);
    });
    t.update(cx, |v, _, cx| {
        v.pending
            .push(super::UserAction::Refresh { force_pr: None });
        v.sync_refresh_spin(cx);
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        assert!(v.shows_manual_refresh_spinner());
        assert!(v.refresh_spin_task.is_some());
        assert!(v.refresh_icon_angle(cx).is_some());
        assert_eq!(v.refresh_status_label(cx), "Retrying…");
        assert_eq!(w.find("Refresh").label(), Some("Refresh · Retrying…"));
        assert!(w.try_find("refresh-status-dot").is_none());
        assert_eq!(w.find("Refresh").bounds(), idle_refresh_bounds);
    });
    t.update(cx, |v, w, cx| {
        v.pending.clear();
        let mut s = (*v.snapshot).clone();
        s.refresh.refreshing = true;
        s.refresh.signed_out = false;
        s.refresh.offline_since = Some(s.captured_at);
        s.config.motion = true;
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        assert!(v.refresh_icon_angle(cx).is_none());
        assert!(v.refresh_spin_task.is_none());
        assert_eq!(v.refresh_status_label(cx), "Offline — click to retry");
        assert!(w.try_find("refresh-status-dot").is_some());
        assert!(w.try_find("refresh-sync-dot").is_none());
        assert_eq!(w.find("Refresh").bounds(), idle_refresh_bounds);
    });
    t.update(cx, |v, _, cx| {
        v.pending
            .push(super::UserAction::Refresh { force_pr: None });
        v.sync_refresh_spin(cx);
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        assert!(v.shows_manual_refresh_spinner());
        assert!(v.refresh_spin_task.is_some());
        assert_eq!(v.refresh_status_label(cx), "Retrying…");
        assert!(w.try_find("refresh-status-dot").is_none());
    });

    // 6. Rate-limited background polls preserve the rate-limited status dot and label; an explicit
    //    manual retry spins and shows "Retrying…".
    t.update(cx, |v, w, cx| {
        v.pending.clear();
        let mut s = (*v.snapshot).clone();
        s.refresh.refreshing = true;
        s.refresh.signed_out = false;
        s.refresh.offline_since = None;
        s.refresh.rate_limited = true;
        s.config.motion = true;
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        assert!(v.refresh_icon_angle(cx).is_none());
        assert!(v.refresh_spin_task.is_none());
        assert_eq!(v.refresh_status_label(cx), "Rate limited — click to retry");
        assert!(w.try_find("refresh-status-dot").is_some());
        assert!(w.try_find("refresh-sync-dot").is_none());
    });
    t.update(cx, |v, _, cx| {
        v.pending
            .push(super::UserAction::Refresh { force_pr: None });
        v.sync_refresh_spin(cx);
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        assert!(v.shows_manual_refresh_spinner());
        assert!(v.refresh_spin_task.is_some());
        assert!(v.refresh_icon_angle(cx).is_some());
        assert_eq!(v.refresh_status_label(cx), "Retrying…");
        assert!(w.try_find("refresh-status-dot").is_none());
        assert!(w.try_find("refresh-sync-dot").is_none());
    });

    // 7. Reduced motion (`config.motion = false`) immediately stops manual spin and keeps the
    //    background sync dot static.
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.refresh.refreshing = true;
        s.refresh.rate_limited = false;
        s.config.motion = false;
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, _, cx| {
        assert!(v.refresh_icon_angle(cx).is_none());
        assert!(v.refresh_spin_task.is_none());
    });
    t.update(cx, |v, _, cx| {
        v.pending.clear();
        v.sync_refresh_spin(cx);
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        assert!(v.refresh_icon_angle(cx).is_none());
        assert!(w.try_find("refresh-sync-dot").is_some());
    });

    // 8. Completing refresh stops spinning and clears the dot cleanly; non-demo snapshots compute
    //    live advancing freshness age, handle unrefreshed fallback, and omit trailing spaces when
    //    Refresh is unbound.
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.is_demo = false;
        s.refresh.refreshing = false;
        s.refresh.last_complete_refresh_at = Some(s.captured_at);
        s.config.motion = true;
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        assert!(v.refresh_icon_angle(cx).is_none());
        assert!(v.refresh_spin_task.is_none());
        assert!(w.try_find("refresh-sync-dot").is_none());
        assert!(w.try_find("refresh-status-dot").is_none());
        assert_eq!(v.refresh_status_label(cx), "Up to date · just now");
        assert_eq!(
            w.find("Refresh").label(),
            Some("Refresh · Up to date · just now")
        );
        assert_eq!(v.refresh_tooltip(cx), "Up to date · just now   r");
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(180));
    t.update(cx, |v, _, cx| {
        assert_eq!(v.refresh_status_label(cx), "Up to date · 3m ago");
        assert_eq!(v.refresh_tooltip(cx), "Up to date · 3m ago   r");
    });
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.refresh.last_complete_refresh_at = None;
        let mut overrides = std::collections::BTreeMap::new();
        overrides.insert(
            riposte_app::config::KeyAction::Refresh,
            (vec![riposte_app::config::KeyCode::Char('u')], 1usize),
        );
        s.config.keymap = riposte_app::config::Keymap::from_overrides(
            &overrides,
            std::path::Path::new("config.toml"),
        )
        .expect("custom refresh binding");
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, cx| {
        assert_eq!(v.refresh_status_label(cx), "Refresh");
        assert_eq!(w.find("Refresh").label(), Some("Refresh"));
        assert_eq!(v.refresh_tooltip(cx), "Refresh   u");
    });
}

#[gpui_kit::test]
fn narrow_toolbar_keeps_brand_switcher_and_utility_rail_unclipped(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    cx.simulate_window_resize(t.window, size(px(900.), px(620.)));
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        let long_team = "PLATFORM-INFRASTRUCTURE-ENGINEERING".to_owned();
        s.config.team_keys.push(long_team.clone());
        v.receive(Arc::new(s), w, cx);
        v.team = Some(long_team);
        for i in 0..12 {
            v.push_feedback(
                format!("Update {i}"),
                super::notifications::NotificationTone::Info,
                cx,
            );
        }
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        let brand = w.find("Riposte").bounds();
        let switcher = w.find("view-switcher").bounds();
        let commands = w.find("Commands").bounds();
        let refresh = w.find("Refresh").bounds();
        let notifications = w.find("Notifications").bounds();
        let settings = w.find("Settings").bounds();
        assert!(
            brand.size.width >= px(80.),
            "Riposte brand must not shrink under a long team breadcrumb: {brand:?}"
        );
        assert!(brand.right() <= switcher.origin.x);
        assert!(switcher.right() <= commands.origin.x);
        assert!(commands.right() <= refresh.origin.x);
        assert!(refresh.right() <= notifications.origin.x);
        assert!(notifications.right() <= settings.origin.x);
        assert!(
            settings.right() <= px(900.),
            "utility rail must remain inside the 900px minimum window width: {settings:?}"
        );
        assert_action_row(
            w,
            &[
                "view-switcher",
                "Commands",
                "Refresh",
                "Notifications",
                "Keyboard shortcuts",
                "Settings",
            ],
        );
    });
}

#[gpui_kit::test]
fn week_bars_are_interactive_and_stuck_prs_align_flush_with_heading(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "Week");
    t.draw(cx);

    let (current_week, target_week, first_stuck_slug) = t.update(cx, |v, _, _| {
        let wk = riposte_core::week::IsoWeek::parse(&v.snapshot.week.iso_week).expect("iso week");
        let rolling = wk.rolling_eight_weeks();
        let slug = v
            .snapshot
            .week
            .stuck
            .first()
            .expect("demo has stuck PR")
            .pr_key
            .slug();
        (wk.to_string(), rolling[6].to_string(), slug)
    });

    // 1. Stuck PR slug aligns flush-left with the "Stuck pull requests" heading.
    t.update(cx, |_, w, _| {
        let heading_x = w.find("stuck-prs-heading").bounds().origin.x;
        let slug_x = w
            .find(format!("stuck-slug-{first_stuck_slug}"))
            .bounds()
            .origin
            .x;
        assert_eq!(
            heading_x, slug_x,
            "Stuck PR rows must align flush-left with the heading"
        );
    });

    // 2. Duration bar tooltips format working seconds accurately (not off by 360x in demo mode),
    //    and clicking an earlier 8-week chart bar navigates to that ISO week.
    let duration_bar_id = format!("week-bar-time-to-merge-{current_week}");
    let bar_id = format!("week-bar-merged-{target_week}");
    t.update(cx, |_, w, _| {
        let duration_bar = w.find(duration_bar_id.clone());
        let duration_label = duration_bar.label().expect("duration bar aria label");
        assert!(
            duration_label.contains("4.2h median"),
            "expected 4.2h median on demo current-week bar, got {duration_label:?}"
        );
        assert!(
            w.try_find(bar_id.clone()).is_some(),
            "expected interactive bar {bar_id}"
        );
    });
    cx.update_window(t.window, |_, w, cx| w.click(bar_id.clone(), cx))
        .expect("click week bar");
    t.draw(cx);
    t.wait(cx, |v, _| v.snapshot.week.iso_week == target_week);
    assert_ne!(current_week, target_week);

    // 3. Switching within the latest eight weeks keeps all 8 bars anchored (same chart window,
    //    only the highlight moves) and lets clicking the current week bar jump back forward.
    let current_bar_id = format!("week-bar-merged-{current_week}");
    t.update(cx, |v, w, _| {
        assert_eq!(v.snapshot.week.chart.selected_index, 6);
        assert_eq!(v.snapshot.week.chart.weeks[7], current_week);
        assert!(
            w.try_find(current_bar_id.clone()).is_some(),
            "current week bar must remain visible in anchored 8-week chart"
        );
    });
    cx.update_window(t.window, |_, w, cx| w.click(current_bar_id.clone(), cx))
        .expect("click current week bar to return");
    t.draw(cx);
    t.wait(cx, |v, _| v.snapshot.week.iso_week == current_week);
}

#[gpui_kit::test]
fn details_history_shows_requested_reviewer_collapses_commits_and_expands_on_view_all(
    cx: &mut TestAppContext,
) {
    use riposte_core::pull::{PrEvent, PrEventKind, ReviewTarget, ReviewVerdict};

    let t = TestInbox::new(cx);
    t.update(cx, |v, w, cx| {
        let key = v.selected.clone().expect("selected PR");
        let mut s = (*v.snapshot).clone();
        let now = s.captured_at;
        let ts = |mins_ago: i64| {
            jiff::Timestamp::from_second(now.as_second() - mins_ago * 60).expect("ts")
        };
        let detail = s.pr_details.get_mut(&key).expect("detail");
        detail.history = vec![
            PrEvent {
                id: "e7".into(),
                at: ts(2),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::User {
                        login: "mina".into(),
                    },
                },
            },
            PrEvent {
                id: "e6".into(),
                at: ts(3),
                kind: PrEventKind::CommitPushed {
                    sha: "fd65447111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
            PrEvent {
                id: "e5".into(),
                at: ts(4),
                kind: PrEventKind::CommitPushed {
                    sha: "0486626111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
            PrEvent {
                id: "e4".into(),
                at: ts(5),
                kind: PrEventKind::CommitPushed {
                    sha: "607f03f111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
            PrEvent {
                id: "e3".into(),
                at: ts(9),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".into(),
                    verdict: ReviewVerdict::Commented,
                    is_bot: false,
                    points_raised: 1,
                },
            },
            PrEvent {
                id: "e2".into(),
                at: ts(10),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".into(),
                    verdict: ReviewVerdict::Commented,
                    is_bot: false,
                    points_raised: 1,
                },
            },
            PrEvent {
                id: "e1".into(),
                at: ts(12),
                kind: PrEventKind::CommentAdded {
                    author: "ci-bot".into(),
                    is_bot: true,
                },
            },
        ];
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(!v.all_history);
        assert!(w.try_find("View all").is_some());
        assert_eq!(
            w.find("history-row-0").label(),
            Some("Review requested from mina")
        );
        assert_eq!(
            w.find("history-row-1").label(),
            Some("jonas pushed 3 commits fd65447")
        );
        assert_eq!(
            w.find("history-row-2").label(),
            Some("mina left a review (2 points)")
        );
        assert!(
            w.try_find("history-row-3").is_none(),
            "bot-only comment must stay hidden in brief view"
        );
    });
    t.click(cx, "View all");
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(v.all_history);
        assert!(w.try_find("Show less").is_some());
        assert_eq!(
            w.find("history-row-6").label(),
            Some("ci-bot bot commented")
        );
    });
    // Switching teams to a different PR resets `all_history` back to brief mode.
    t.click(cx, "team-API");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(!v.all_history);
    });
}

#[test]
fn classify_config_startup_error_distinguishes_missing_file_from_broken_symlink() {
    let root =
        std::env::temp_dir().join(format!("riposte-startup-classify-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    // 1. Truly absent config file classifies as MissingConfig.
    let missing_path = root.join("config.toml");
    let err = riposte_app::config::ConfigReloader::load(&missing_path).unwrap_err();
    let classified = super::classify_config_startup_error(&missing_path, &err);
    assert!(
        classified.is_missing_config(),
        "absent config.toml must classify as MissingConfig, got {classified:?}"
    );

    // 2. Broken symlink at config.toml also yields Io(NotFound), yet must classify as Error.
    #[cfg(unix)]
    {
        let broken_link = root.join("broken.toml");
        std::os::unix::fs::symlink(root.join("target-does-not-exist.toml"), &broken_link).unwrap();
        let err = riposte_app::config::ConfigReloader::load(&broken_link).unwrap_err();
        let classified = super::classify_config_startup_error(&broken_link, &err);
        assert!(
            !classified.is_missing_config(),
            "dangling symlink must classify as Error, not MissingConfig"
        );
    }

    // 3. Invalid TOML syntax classifies as Error even if message text mentions "not found".
    let invalid_path = root.join("invalid.toml");
    std::fs::write(&invalid_path, "owners = \"not found\"\n").unwrap();
    let err = riposte_app::config::ConfigReloader::load(&invalid_path).unwrap_err();
    let classified = super::classify_config_startup_error(&invalid_path, &err);
    assert!(!classified.is_missing_config());

    std::fs::remove_dir_all(&root).unwrap();
}

#[derive(Debug)]
struct ColdBackend {
    tx: tokio::sync::watch::Sender<Arc<super::DashboardSnapshot>>,
    shutdown_called: Arc<std::sync::atomic::AtomicBool>,
}
impl ColdBackend {
    fn new(tx: tokio::sync::watch::Sender<Arc<super::DashboardSnapshot>>) -> Self {
        Self {
            tx,
            shutdown_called: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}
impl super::UiBackend for ColdBackend {
    fn subscribe(&self) -> tokio::sync::watch::Receiver<Arc<super::DashboardSnapshot>> {
        self.tx.subscribe()
    }
    fn dispatch(
        &self,
        _: super::UserAction,
    ) -> riposte_app::program::BoxFuture<
        '_,
        Result<super::ActionOutcome, riposte_app::backend::BackendError>,
    > {
        Box::pin(async {
            Ok(super::ActionOutcome::Accepted {
                message: "ok".into(),
            })
        })
    }
    fn attach_handoff<'a>(
        &'a self,
        _: &'a super::SessionTarget,
    ) -> riposte_app::program::BoxFuture<
        'a,
        Result<riposte_app::agent::AttachOutcome, riposte_app::backend::BackendError>,
    > {
        Box::pin(async { Err(riposte_app::backend::BackendError::ShuttingDown) })
    }
    fn shutdown(&self) -> riposte_app::program::BoxFuture<'_, ()> {
        self.shutdown_called
            .store(true, std::sync::atomic::Ordering::Release);
        Box::pin(async {})
    }
}

#[gpui_kit::test]
fn async_startup_loader_transitions_to_welcome_card_and_inbox(cx: &mut TestAppContext) {
    cx.update(initialize);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let handle = runtime.handle().clone();

    // 1. Live launch starts in ShellState::Loading with startup loader, then transitions to a calm
    //    missing-config welcome card (no red Details panel) when config.toml is absent.
    let (tx_missing, rx_missing) = tokio::sync::oneshot::channel();
    let mut shell = None;
    let window = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let s = cx.new(|cx| {
            super::AppShell::loading_from_receiver(
                rx_missing,
                None,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
                handle.clone(),
                w,
                cx,
            )
        });
        shell = Some(s.clone());
        gpui_kit::base::Root::new(s, w, cx)
    });
    let shell = shell.unwrap();
    let draw = |cx: &mut TestAppContext| {
        for _ in 0..3 {
            runtime.block_on(tokio::task::yield_now());
            cx.run_until_parked();
            cx.update_window(window.into(), |_, w, cx| w.render_frame(cx))
                .unwrap();
        }
    };
    draw(cx);
    cx.update_window(window.into(), |_, w, _| {
        assert!(w.try_find("startup-loader").is_some());
        assert!(w.try_find("startup-loader-spinner").is_some());
    })
    .unwrap();

    tx_missing
        .send(Err(super::StartupFailure::MissingConfig(
            "could not read configuration file config.toml: No such file or directory (os error 2)"
                .into(),
        )))
        .ok();
    draw(cx);
    cx.update_window(window.into(), |_, w, _| {
        assert!(w.try_find("startup-loader").is_none());
        assert!(w.try_find("startup-welcome-note").is_some());
        assert!(w.try_find("startup-error-details").is_none());
        assert_action_row(w, &["Run setup", "Retry", "Try demo mode", "Quit"]);
    })
    .unwrap();

    // 2. Non-config errors (even containing "No such file") MUST show red Details, never welcome.
    cx.update_window(window.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.enter_startup(
                super::StartupFailure::Error(
                    "local store I/O error: No such file or directory (os error 2)".into(),
                ),
                w,
                cx,
            );
        });
    })
    .unwrap();
    draw(cx);
    cx.update_window(window.into(), |_, w, _| {
        assert!(w.try_find("startup-welcome-note").is_none());
        assert!(w.try_find("startup-error-details").is_some());
    })
    .unwrap();

    // 3. Resolving ShellState::Loading with Ok(backend) transitions directly into ShellState::Ready.
    let (tx_ok, rx_ok) = tokio::sync::oneshot::channel();
    let mut ready_shell = None;
    let ready_window = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let s = cx.new(|cx| {
            super::AppShell::loading_from_receiver(
                rx_ok,
                None,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
                handle.clone(),
                w,
                cx,
            )
        });
        ready_shell = Some(s.clone());
        gpui_kit::base::Root::new(s, w, cx)
    });
    let ready_shell = ready_shell.unwrap();
    tx_ok
        .send(Ok(Arc::new(DemoBackend::new()) as Arc<dyn super::UiBackend>))
        .ok();
    for _ in 0..3 {
        runtime.block_on(tokio::task::yield_now());
        cx.run_until_parked();
        cx.update_window(ready_window.into(), |_, w, cx| w.render_frame(cx))
            .unwrap();
    }
    let is_ready = ready_shell.read_with(cx, |s, _| {
        matches!(s.state, super::ShellState::Ready { .. })
    });
    assert!(is_ready, "async Ok startup must enter ShellState::Ready");

    // 4. If the shell left Loading before startup resolves, the unconsumed backend shuts down cleanly.
    let (tx_late, rx_late) = tokio::sync::oneshot::channel();
    let mut late_shell = None;
    let late_window = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let s = cx.new(|cx| {
            super::AppShell::loading_from_receiver(
                rx_late,
                None,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
                handle.clone(),
                w,
                cx,
            )
        });
        late_shell = Some(s.clone());
        gpui_kit::base::Root::new(s, w, cx)
    });
    let late_shell = late_shell.unwrap();
    cx.update_window(late_window.into(), |_, w, cx| {
        late_shell.update(cx, |s, cx| {
            s.enter_startup(super::StartupFailure::Error("cancelled".into()), w, cx);
        });
    })
    .unwrap();
    let (snap_tx, _) = tokio::sync::watch::channel(DemoBackend::new().current_snapshot());
    let spy = Arc::new(ColdBackend::new(snap_tx));
    let shutdown_flag = spy.shutdown_called.clone();
    tx_late.send(Ok(spy as Arc<dyn super::UiBackend>)).ok();
    for _ in 0..3 {
        cx.run_until_parked();
        runtime.block_on(tokio::task::yield_now());
    }
    assert!(
        shutdown_flag.load(std::sync::atomic::Ordering::Acquire),
        "unconsumed startup backend must be shut down cleanly"
    );
}

#[gpui_kit::test]
fn blank_embedded_setup_terminal_shows_loader_until_output_arrives(cx: &mut TestAppContext) {
    cx.update(initialize);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let handle = runtime.handle().clone();
    let mut shell = None;
    let window = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let s = cx.new(|cx| {
            super::AppShell::new(
                Err(super::StartupFailure::MissingConfig(
                    "config.toml not found".into(),
                )),
                None,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
                handle.clone(),
                w,
                cx,
            )
        });
        shell = Some(s.clone());
        gpui_kit::base::Root::new(s, w, cx)
    });
    let shell = shell.unwrap();
    let draw = |cx: &mut TestAppContext| {
        for _ in 0..3 {
            runtime.block_on(tokio::task::yield_now());
            cx.run_until_parked();
            cx.update_window(window.into(), |_, w, cx| w.render_frame(cx))
                .unwrap();
        }
    };
    draw(cx);
    // 1. Blank PTY shows overlay loader while terminal keeps keyboard focus.
    cx.update_window(window.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.start_setup_fixture("", w, cx);
        });
    })
    .unwrap();
    draw(cx);
    cx.update_window(window.into(), |_, w, cx| {
        assert!(w.try_find("setup-pty-loader").is_some());
        assert!(w.try_find("setup-pty-spinner").is_some());
        let focused = match &shell.read(cx).state {
            super::ShellState::Startup {
                setup: Some(term), ..
            } => term.state.read(cx).focus_handle().is_focused(w),
            _ => false,
        };
        assert!(
            focused,
            "setup-pty-loader overlay must not steal keyboard focus from the setup terminal"
        );
    })
    .unwrap();

    // 2. Exiting with zero output hides the overlay loader cleanly.
    cx.update_window(window.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.handle_setup_exit(Some(1), None, w, cx);
        });
    })
    .unwrap();
    draw(cx);
    cx.update_window(window.into(), |_, w, _| {
        assert!(w.try_find("setup-pty-loader").is_none());
    })
    .unwrap();

    // 3. Once setup emits visible text, the overlay hides and stays hidden even if the screen clears.
    cx.update_window(window.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.start_setup_fixture("Preparing Riposte setup...\r\n", w, cx);
        });
    })
    .unwrap();
    draw(cx);
    cx.update_window(window.into(), |_, w, cx| {
        assert!(w.try_find("setup-pty-loader").is_none());
        let term_state = match &shell.read(cx).state {
            super::ShellState::Startup {
                setup: Some(term), ..
            } => Some(term.state.clone()),
            _ => None,
        };
        if let Some(term_state) = term_state {
            let empty_snapshot = gpui_cn::terminal::TerminalSnapshot::default();
            term_state.update(cx, |ts, cx| ts.apply(&empty_snapshot, cx));
        }
    })
    .unwrap();
    draw(cx);
    cx.update_window(window.into(), |_, w, _| {
        assert!(
            w.try_find("setup-pty-loader").is_none(),
            "clearing the setup viewport after output arrived must not re-show setup-pty-loader"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn cold_start_inbox_shows_skeletons_spinner_and_opens_first_populated_queue(
    cx: &mut TestAppContext,
) {
    cx.update(initialize);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let base = DemoBackend::new().current_snapshot();
    let waiting_item = base
        .board
        .items
        .iter()
        .find(|i| i.group == AttentionGroup::Waiting)
        .expect("demo waiting item")
        .clone();
    let waiting_detail = base
        .pr_details
        .get(&waiting_item.key)
        .expect("waiting detail")
        .clone();

    let mut cold = (*base).clone();
    cold.is_demo = false;
    cold.board.items.clear();
    cold.pr_details.clear();
    cold.refresh.has_cache = false;
    cold.refresh.refreshing = true;
    cold.refresh.signed_out = false;
    cold.refresh.offline_since = None;

    let (tx, _) = tokio::sync::watch::channel(Arc::new(cold.clone()));
    let backend: Arc<dyn super::UiBackend> = Arc::new(ColdBackend::new(tx.clone()));
    let handle = runtime.handle().clone();
    let mut view = None;
    let window = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let v = cx.new(|cx| {
            Inbox::new(
                backend.clone(),
                handle.clone(),
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
                w,
                cx,
            )
        });
        view = Some(v.clone());
        gpui_kit::base::Root::new(v, w, cx)
    });
    let view = view.unwrap();
    let draw = |cx: &mut TestAppContext| {
        for _ in 0..3 {
            runtime.block_on(tokio::task::yield_now());
            cx.run_until_parked();
            cx.update_window(window.into(), |_, w, cx| w.render_frame(cx))
                .unwrap();
        }
    };
    draw(cx);
    cx.update_window(window.into(), |_, w, _| {
        assert!(w.try_find("inbox-loading-skeletons").is_some());
        assert!(w.try_find("inbox-loading-state").is_some());
        assert!(w.try_find("inbox-loading-spinner").is_some());
    })
    .unwrap();

    // First refresh delivers a PR only in Waiting: Inbox lands on Waiting and clears loaders.
    let mut loaded = cold.clone();
    loaded.generation = 2;
    loaded.refresh.has_cache = true;
    loaded.refresh.refreshing = false;
    loaded.board.items = vec![waiting_item.clone()];
    loaded
        .pr_details
        .insert(waiting_item.key.clone(), waiting_detail);
    let _ = tx.send(Arc::new(loaded));
    draw(cx);
    cx.update_window(window.into(), |_, w, cx| {
        assert!(w.try_find("inbox-loading-skeletons").is_none());
        assert!(w.try_find("inbox-loading-state").is_none());
        let inbox = view.read(cx);
        assert_eq!(inbox.category, Some(AttentionGroup::Waiting));
        assert_eq!(inbox.selected.as_ref(), Some(&waiting_item.key));
    })
    .unwrap();

    // Completed refresh with zero open PRs shows Refresh and Open Settings.
    let mut empty_done = cold;
    empty_done.generation = 3;
    empty_done.refresh.has_cache = true;
    empty_done.refresh.refreshing = false;
    let _ = tx.send(Arc::new(empty_done));
    draw(cx);
    cx.update_window(window.into(), |_, w, _| {
        let scope = w.within("inbox-empty-state");
        assert!(scope.try_find("Refresh").is_some());
        assert!(scope.try_find("Open Settings").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn cold_start_respects_user_filters_reduced_motion_and_offline_empty_state(
    cx: &mut TestAppContext,
) {
    cx.update(initialize);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let base = DemoBackend::new().current_snapshot();
    let waiting_item = base
        .board
        .items
        .iter()
        .find(|i| i.group == AttentionGroup::Waiting)
        .expect("demo waiting item")
        .clone();
    let waiting_detail = base
        .pr_details
        .get(&waiting_item.key)
        .expect("waiting detail")
        .clone();

    let mut cold = (*base).clone();
    cold.is_demo = false;
    cold.config.motion = false;
    cold.board.items.clear();
    cold.pr_details.clear();
    cold.refresh.has_cache = false;
    cold.refresh.refreshing = true;
    cold.refresh.signed_out = false;
    cold.refresh.offline_since = None;

    let (tx, _) = tokio::sync::watch::channel(Arc::new(cold.clone()));
    let backend: Arc<dyn super::UiBackend> = Arc::new(ColdBackend::new(tx.clone()));
    let handle = runtime.handle().clone();
    let mut view = None;
    let window = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let v = cx.new(|cx| {
            Inbox::new(
                backend.clone(),
                handle.clone(),
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
                w,
                cx,
            )
        });
        view = Some(v.clone());
        gpui_kit::base::Root::new(v, w, cx)
    });
    let view = view.unwrap();
    let draw = |cx: &mut TestAppContext| {
        for _ in 0..3 {
            runtime.block_on(tokio::task::yield_now());
            cx.run_until_parked();
            cx.update_window(window.into(), |_, w, cx| w.render_frame(cx))
                .unwrap();
        }
    };
    draw(cx);
    // 1. Reduced motion holds still without spawning a refresh spin task while rendering loaders.
    cx.update_window(window.into(), |_, w, cx| {
        assert!(gpui_cn::Theme::holds_still(cx));
        assert!(view.read(cx).refresh_spin_task.is_none());
        assert!(w.try_find("inbox-loading-skeletons").is_some());
        assert!(w.try_find("inbox-loading-state").is_some());
    })
    .unwrap();

    // 2. Offline empty state during background refresh MUST NOT spin or hide Refresh.
    let mut offline = cold.clone();
    offline.generation = 2;
    offline.refresh.offline_since = Some(jiff::Timestamp::UNIX_EPOCH);
    offline.refresh.refreshing = true;
    let _ = tx.send(Arc::new(offline));
    draw(cx);
    cx.update_window(window.into(), |_, w, _| {
        let scope = w.within("inbox-empty-state");
        assert!(scope.try_find("inbox-empty-refresh-spinner").is_none());
        assert!(scope.try_find("Refresh").is_some());
    })
    .unwrap();

    // 3. Explicit queue selection during cold start takes precedence over initial auto-landing.
    cx.update_window(window.into(), |_, w, cx| {
        w.click("category-All PRs", cx);
    })
    .unwrap();
    draw(cx);
    let mut loaded = cold;
    loaded.generation = 3;
    loaded.refresh.has_cache = true;
    loaded.refresh.refreshing = false;
    loaded.board.items = vec![waiting_item.clone()];
    loaded
        .pr_details
        .insert(waiting_item.key.clone(), waiting_detail);
    let _ = tx.send(Arc::new(loaded));
    draw(cx);
    let category = view.read_with(cx, |v, _| v.category);
    assert_eq!(
        category, None,
        "explicit All PRs filter chosen during cold start must not be overridden"
    );
}

#[gpui_kit::test]
fn details_commit_links_and_phantom_closed_filtering_in_brief_and_full_history(
    cx: &mut TestAppContext,
) {
    use riposte_core::pull::{PrEvent, PrEventKind, ReviewTarget, ReviewVerdict};

    let t = TestInbox::new(cx);
    let head_sha = t.update(cx, |v, w, cx| {
        let key = v.selected.clone().expect("selected PR");
        let mut s = (*v.snapshot).clone();
        let now = s.captured_at;
        let ts =
            |secs_ago: i64| jiff::Timestamp::from_second(now.as_second() - secs_ago).expect("ts");
        let detail = s.pr_details.get_mut(&key).expect("detail");
        let head = detail.pull_request.head_sha.clone();
        detail.history = vec![
            PrEvent {
                id: "m1".into(),
                at: ts(10),
                kind: PrEventKind::Merged {
                    by: Some("jonas".into()),
                },
            },
            PrEvent {
                id: "c1".into(),
                at: ts(11),
                kind: PrEventKind::Closed,
            },
            PrEvent {
                id: "r1".into(),
                at: ts(60),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".into(),
                    verdict: ReviewVerdict::Approved,
                    is_bot: false,
                    points_raised: 0,
                },
            },
            PrEvent {
                id: "p1".into(),
                at: ts(120),
                kind: PrEventKind::CommitPushed {
                    sha: "e2f26df111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
            PrEvent {
                id: "q1".into(),
                at: ts(180),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::User {
                        login: "aiko".into(),
                    },
                },
            },
        ];
        v.receive(Arc::new(s), w, cx);
        head
    });
    t.draw(cx);

    // 1. Phantom Closed co-emitted with Merged is hidden in both brief AND View all history,
    //    and History commit chip + header commit SHA dispatch validated OpenCommit links.
    t.update(cx, |_, w, _| {
        for i in 0..5 {
            if let Some(row) = w.try_find(format!("history-row-{i}")) {
                assert_ne!(row.label(), Some("Closed"));
            }
        }
        assert!(w.try_find("history-commit-2").is_some());
    });
    t.click(cx, "View all");
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert!(w.try_find("history-row-3").is_some());
        assert!(w.try_find("history-row-4").is_none());
        for i in 0..4 {
            assert_ne!(w.find(format!("history-row-{i}")).label(), Some("Closed"));
        }
    });
    t.click(cx, "history-commit-2");
    t.wait(cx, |v, _| {
        v.notifications.latest_entry().is_some_and(|e| {
            e.body
                .contains("/commits/e2f26df111111111111111111111111111111111")
        })
    });
    t.click(cx, "open-head-commit");
    t.wait(cx, |v, _| {
        v.notifications
            .latest_entry()
            .is_some_and(|e| e.body.contains("/commits/") && e.body.contains(&head_sha))
    });
}

#[gpui_kit::test]
fn pr_cards_display_quiet_live_dot_dynamic_workflow_badges(cx: &mut TestAppContext) {
    let t = TestInbox::new(cx);
    t.click(cx, "category-All PRs");
    t.draw(cx);

    t.update(cx, |_, w, _| {
        // Active Hold session (NeedsYou) on author PR -> "Defending · needs you".
        assert_eq!(
            w.find("workflow-badge-acme/web-app#95").label(),
            Some("Defending · needs you")
        );
        // Active Working session on teammate PR -> "Attacking · active".
        assert_eq!(
            w.find("workflow-badge-acme/api#118").label(),
            Some("Attacking · active")
        );
        // Active Watching session on author PR -> "Defending · watching".
        assert_eq!(
            w.find("workflow-badge-acme/web-app#98").label(),
            Some("Defending · watching")
        );
        // Idle waiting PR -> static "Defend" (no active suffix).
        assert_eq!(
            w.find("workflow-badge-acme/web-app#99").label(),
            Some("Defend")
        );
    });
}

#[gpui_kit::test]
fn shortcuts_modal_uses_two_column_close_layout_and_updates_menu_opens_updates_tab(
    cx: &mut TestAppContext,
) {
    let t = TestInbox::new(cx);
    t.draw(cx);

    // 1. Keyboard shortcuts and Commands modals use a subtle 32x32 header × close icon (no filled
    //    header Cancel button), and Keyboard shortcuts renders the 2-column shortcuts grid.
    t.click(cx, "Keyboard shortcuts");
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::Help));
        assert!(w.try_find("shortcuts-grid").is_some());
        let close = w.find("dialog-close");
        assert_eq!(close.role(), Some(gpui_kit::Role::Button));
        assert_eq!(close.bounds().size, size(px(32.), px(32.)));
        assert_eq!(close.label(), Some("Close"));
        assert!(w.try_find("Cancel").is_none());
    });
    t.click(cx, "dialog-close");
    t.draw(cx);
    t.update(cx, |v, _, _| assert!(v.dialog.is_none()));

    t.click(cx, "Commands");
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::Commands));
        let close = w.find("dialog-close");
        assert_eq!(close.role(), Some(gpui_kit::Role::Button));
        assert_eq!(close.bounds().size, size(px(32.), px(32.)));
        assert_eq!(close.label(), Some("Close"));
        assert!(w.try_find("Cancel").is_none());
    });
    t.click(cx, "dialog-close");
    t.draw(cx);
    t.update(cx, |v, _, _| assert!(v.dialog.is_none()));

    // 1b. Confirmation and decision-submit modals pair footer Cancel beside the primary action and
    //     keep the 32x32 header × close icon aligned with the heading.
    t.click(cx, "Not yet");
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(matches!(v.dialog, Some(Dialog::Hold { defer: true, .. })));
        assert_eq!(w.find("dialog-close").bounds().size, size(px(32.), px(32.)));
        assert_action_row(w, &["Cancel", "Ask to wait"]);
    });
    t.click(cx, "Cancel");
    t.draw(cx);
    t.update(cx, |v, _, _| assert!(v.dialog.is_none()));

    t.update(cx, |v, w, cx| {
        let key = v.selected.clone().expect("selected PR");
        v.dialog = Some(Dialog::Launch(
            key,
            riposte_core::agent::WorkflowKind::Defend,
            riposte_core::agent::AgentProvider::Claude,
        ));
        cx.notify();
        let _ = w;
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert_eq!(w.find("dialog-close").bounds().size, size(px(32.), px(32.)));
        assert_action_row(w, &["Cancel", "Start with Auto"]);
    });
    t.click(cx, "Cancel");
    t.draw(cx);

    t.update(cx, |v, _, cx| {
        let session = v.current().unwrap().session.as_ref().unwrap();
        v.dialog = Some(Dialog::Session(super::SessionTarget {
            pr_key: session.session.pr_key.clone(),
            session_id: session.session.session_id.clone(),
        }));
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert_eq!(w.find("dialog-close").bounds().size, size(px(32.), px(32.)));
        assert_action_row(w, &["Cancel", "Stop session"]);
    });
    t.click(cx, "Cancel");
    t.draw(cx);

    t.update(cx, |v, _, cx| {
        v.dialog = Some(Dialog::Quit);
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert_eq!(w.find("dialog-close").bounds().size, size(px(32.), px(32.)));
        assert_action_row(w, &["Cancel", "Quit Riposte"]);
    });
    t.click(cx, "Cancel");
    t.draw(cx);

    // 1c. Opening an Inbox::modal while an exited terminal pane (which mounts its own "Close"
    //     link) is visible must not collide on element IDs.
    let exit_target = t.update(cx, |v, _, _| {
        let session = v.current().unwrap().session.as_ref().unwrap();
        super::SessionTarget {
            pr_key: session.session.pr_key.clone(),
            session_id: session.session.session_id.clone(),
        }
    });
    t.update(cx, |v, w, cx| {
        v.exited(&exit_target, w, cx);
    });
    t.wait(cx, |v, _| v.pending.is_empty());
    t.click(cx, "Commands");
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::Commands));
        assert!(v.current_pane().is_some_and(|p| p.ended));
        assert!(w.try_find("Close").is_some());
        assert_eq!(w.find("dialog-close").bounds().size, size(px(32.), px(32.)));
    });
    t.click(cx, "dialog-close");
    t.draw(cx);
    t.update(cx, |v, _, _| assert!(v.dialog.is_none()));
    t.click(cx, "Close");
    t.draw(cx);

    // 2. macOS "Check for Updates…" app menu intent opens Settings directly to Updates and runs check.
    t.update(cx, |v, w, cx| {
        v.act(super::Intent::OpenUpdatesAndCheck, w, cx);
    });
    t.wait(cx, |v, _| v.settings.is_some());
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(v.dialog == Some(Dialog::Settings));
        let close = w.find("Close settings");
        assert_eq!(close.role(), Some(gpui_kit::Role::Button));
        assert_eq!(close.bounds().size, size(px(32.), px(32.)));
        assert_eq!(close.label(), Some("Close settings"));
        assert!(w.try_find("updates-desktop-card").is_some());
        assert!(w.try_find("updates-skills-card").is_some());
        assert!(w.try_find("toggle-check").is_some());
        assert!(w.try_find("health-doctor-card").is_none());
        assert!(
            v.update_status
                .as_deref()
                .is_some_and(|m| m.contains("Demo mode"))
        );
    });

    // 3. Re-invoking OpenUpdatesAndCheck while Settings has unsaved edits preserves the draft.
    t.click(cx, "settings-General");
    t.click(cx, "toggle-emoji");
    t.update(cx, |v, _, _| {
        assert!(v.settings.as_ref().unwrap().is_dirty());
    });
    t.update(cx, |v, w, cx| {
        v.act(super::Intent::OpenUpdatesAndCheck, w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        assert!(v.settings.as_ref().unwrap().is_dirty());
        assert!(w.try_find("updates-desktop-card").is_some());
    });
    t.click(cx, "Cancel");
    t.draw(cx);

    // 4. Confirm merge shows footer Cancel (and fallback Start Defend when refused); while a
    //    direct merge is in flight, OpenUpdatesAndCheck is ignored, footer Cancel is hidden, and
    //    the header × close icon is disabled in AccessKit and refuses clicks.
    t.update(cx, |v, w, cx| {
        let key = v.selected.clone().expect("selected PR");
        let sha = v
            .snapshot
            .pr_details
            .get(&key)
            .expect("selected detail")
            .pull_request
            .head_sha
            .clone();
        v.dialog = Some(Dialog::Merge {
            pr_key: key.clone(),
            head_sha: sha.clone(),
            base_branch: "main".into(),
            merge_queue: false,
            method: Some(riposte_core::agent::MergeMethod::Squash),
            stale: false,
            error_fallback: Some("Base branch changed".into()),
        });
        cx.notify();
        let _ = w;
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        let close = w.find("dialog-close");
        assert_eq!(close.role(), Some(gpui_kit::Role::Button));
        assert_ne!(close.disabled(), Some(true));
        assert_eq!(close.bounds().size, size(px(32.), px(32.)));
    });
    t.update(cx, |v, w, cx| {
        let key = v.selected.clone().expect("selected PR");
        let sha = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned();
        v.dialog = Some(Dialog::Merge {
            pr_key: key.clone(),
            head_sha: sha.clone(),
            base_branch: "main".into(),
            merge_queue: false,
            method: Some(riposte_core::agent::MergeMethod::Squash),
            stale: false,
            error_fallback: None,
        });
        v.pending
            .push(riposte_app::backend::UserAction::MergePullRequest {
                request: riposte_app::backend::DirectMergeRequest {
                    pr_key: key,
                    head_sha: sha,
                    base_branch: "main".into(),
                    method: Some(riposte_core::agent::MergeMethod::Squash),
                },
            });
        v.act(super::Intent::OpenUpdatesAndCheck, w, cx);
        assert!(matches!(v.dialog, Some(Dialog::Merge { .. })));
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert!(w.try_find("Cancel").is_none());
        let close = w.find("dialog-close");
        assert_eq!(close.role(), Some(gpui_kit::Role::Button));
        assert_eq!(close.disabled(), Some(true));
        assert_eq!(close.bounds().size, size(px(32.), px(32.)));
    });
    t.click(cx, "dialog-close");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(matches!(v.dialog, Some(Dialog::Merge { .. })));
    });
}

#[gpui_kit::test]
fn active_attack_on_bot_pr_and_collapsed_dismissals_render_accurately(cx: &mut TestAppContext) {
    use riposte_core::pull::{PrEvent, PrEventKind};

    let t = TestInbox::new(cx);
    t.click(cx, "category-All PRs");
    t.draw(cx);

    // Active Attack session (`Role::Reviewer`) on a bot PR shows "Attacking · active", not "Flèche".
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        let bot_item = s
            .board
            .items
            .iter()
            .find(|i| {
                i.eligible_workflows
                    .contains(&riposte_core::agent::WorkflowKind::Fleche)
            })
            .expect("demo bot PR");
        let bot_key = bot_item.key.clone();
        let now = s.captured_at;
        let detail = s.pr_details.get_mut(&bot_key).expect("bot detail");
        detail.session = Some(riposte_app::backend::SessionSnapshot {
            session: riposte_app::store::StoredSession {
                session_id: "sess-attack-bot".into(),
                pr_key: bot_key.clone(),
                provider: riposte_core::agent::AgentProvider::Claude,
                role: riposte_core::agent::Role::Reviewer,
                finish_mode: riposte_core::agent::FinishMode::Hold,
                external_session_id: None,
                rex_block_id: None,
                activity: None,
                watching: false,
                terminal_prompt: None,
                stopped: false,
                launch_state: riposte_app::store::SessionLaunchState::Active,
                unexpected_exit_at: None,
                heartbeat_at: Some(now),
                state_changed_at: now,
                created_at: now,
                updated_at: now,
            },
            signal: riposte_core::agent::SessionSignal::Active {
                provider: riposte_core::agent::AgentProvider::Claude,
                activity: riposte_core::agent::AgentActivity::Reviewing,
                since: now,
            },
            can_attach: false,
            can_stop: true,
            fallback_hint: None,
            host_destination: None,
        });
        detail.history = vec![
            PrEvent {
                id: "d2".into(),
                at: jiff::Timestamp::from_second(now.as_second() - 60).expect("ts"),
                kind: PrEventKind::ReviewDismissed {
                    reviewer: Some("mina".into()),
                    dismissed_by: Some("jonas".into()),
                    previous_verdict: None,
                },
            },
            PrEvent {
                id: "d1".into(),
                at: jiff::Timestamp::from_second(now.as_second() - 120).expect("ts"),
                kind: PrEventKind::ReviewDismissed {
                    reviewer: Some("mina".into()),
                    dismissed_by: Some("jonas".into()),
                    previous_verdict: None,
                },
            },
        ];
        v.receive(Arc::new(s), w, cx);
        v.act(super::Intent::Select(bot_key), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        let key = v.selected.clone().expect("selected bot PR");
        assert_eq!(
            w.find(format!("workflow-badge-{}", key.slug())).label(),
            Some("Attacking · active")
        );
        assert_eq!(
            w.find("history-row-0").label(),
            Some("mina had 2 reviews dismissed")
        );
    });
}

#[gpui_kit::test]
fn maintainer_landed_direct_merge_uses_attack_fallback_and_read_only_author_hides_merge(
    cx: &mut TestAppContext,
) {
    use riposte_core::agent::MergeMethod;
    use riposte_core::pull::{
        AuthorAssociation, Mergeability, PrKey, RepoMergeMethods, Review, ReviewVerdict,
        ViewerPermission,
    };

    let t = TestInbox::new(cx);
    t.click(cx, "category-All PRs");
    t.draw(cx);

    // 1. Configure `acme/api#118` (teammate/external PR) as idle, approved, green, and
    //    maintainer-landed with Admin permission.
    let ext_key = PrKey::parse("acme/api#118").expect("key");
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        let d = s.pr_details.get_mut(&ext_key).expect("detail 118");
        d.session = None;
        d.open_hold = None;
        d.open_question = None;
        d.pull_request.mergeability = Mergeability::Mergeable;
        d.pull_request.resolved_threads = d.pull_request.total_threads;
        for thread in &mut d.pull_request.review_threads {
            thread.is_resolved = true;
        }
        d.pull_request.reviews = vec![Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: s.captured_at,
            is_bot: false,
            commit_sha: Some(d.pull_request.head_sha.clone()),
        }];
        d.pull_request.viewer_permission = Some(ViewerPermission::Admin);
        d.pull_request.author_association = Some(AuthorAssociation::FirstTimeContributor);
        d.pull_request.is_cross_repository = true;
        d.pull_request.repo_merge_methods =
            Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash)));
        if let Some(item) = s.board.items.iter_mut().find(|i| i.key == ext_key) {
            item.viewer_can_land = true;
            item.is_external_contributor = true;
        }
        v.receive(Arc::new(s), w, cx);
        v.act(super::Intent::Select(ext_key.clone()), w, cx);
    });
    t.draw(cx);

    // Primary Merge… callout and secondary Start Attack render for approved maintainer-landed PR.
    t.update(cx, |_, w, _| {
        assert!(w.try_find("direct-merge-callout").is_some());
        assert!(w.try_find("Merge…").is_some());
        assert!(w.try_find("Start Attack").is_some());
    });

    // Opening Merge… and simulating a refused error shows Start Attack fallback (not Start Defend).
    t.click(cx, "Merge…");
    t.draw(cx);
    t.update(cx, |v, _, cx| {
        if let Some(Dialog::Merge { error_fallback, .. }) = &mut v.dialog {
            *error_fallback = Some("Pull request is out of date with main.".into());
        }
        v.dialog_feedback = Some("Pull request is out of date with main.".into());
        cx.notify();
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        let modal = w.within("dialog-card");
        assert!(modal.try_find("Start Attack").is_some());
        assert!(modal.try_find("Start Defend").is_none());
    });
    t.keys(cx, "escape");

    // 2. Configure `acme/web-app#95` (author PR) as idle and read-only -> Merge… MUST be hidden,
    //    and launcher permission helper reflects non-merging updates.
    let own_key = PrKey::parse("acme/web-app#95").expect("own key");
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        let d = s.pr_details.get_mut(&own_key).expect("detail 95");
        d.session = None;
        d.open_hold = None;
        d.open_question = None;
        d.pull_request.viewer_permission = Some(ViewerPermission::Read);
        if let Some(item) = s.board.items.iter_mut().find(|i| i.key == own_key) {
            item.viewer_can_land = false;
        }
        v.receive(Arc::new(s), w, cx);
        v.act(super::Intent::Select(own_key.clone()), w, cx);
    });
    t.draw(cx);
    t.update(cx, |_, w, _| {
        assert!(w.try_find("direct-merge-callout").is_none());
        assert!(w.try_find("Merge…").is_none());
        assert!(w.try_find("Start Defend").is_some());
    });
    assert_eq!(
        super::launcher::permission(riposte_core::agent::WorkflowKind::Attack, true),
        "approve and merge"
    );
    assert_eq!(
        super::launcher::permission(riposte_core::agent::WorkflowKind::Defend, false),
        "update"
    );
    assert_eq!(
        super::launcher::permission(riposte_core::agent::WorkflowKind::Fleche, false),
        "approve"
    );

    // 3. On a bot PR with unknown viewer_permission (non-maintainer repo), Flèche evaluates
    //    can_land_for_workflow as true while Attack evaluates as false (approve-only).
    let bot_key = PrKey::parse("acme/design-kit#64").expect("bot key");
    t.update(cx, |v, _, _| {
        let bot_detail = v.snapshot.pr_details.get(&bot_key).expect("bot detail");
        assert!(super::launcher::can_land_for_workflow(
            &v.snapshot,
            &bot_detail.pull_request,
            riposte_core::agent::WorkflowKind::Fleche,
        ));
        assert!(!super::launcher::can_land_for_workflow(
            &v.snapshot,
            &bot_detail.pull_request,
            riposte_core::agent::WorkflowKind::Attack,
        ));
    });
}

#[gpui_kit::test]
fn attack_auto_launch_requires_permission_refresh_before_confirming(cx: &mut TestAppContext) {
    use super::{FinishMode, WorkflowKind};
    use riposte_core::pull::{AuthorAssociation, PrKey, ViewerPermission};

    let t = TestInbox::new(cx);
    t.click(cx, "category-All PRs");
    t.draw(cx);

    // Stop DemoBackend's pre-seeded Codex session on acme/api#118 so launching Attack creates a
    // brand-new session rather than focusing the pre-seeded demo session.
    let ext_key = PrKey::parse("acme/api#118").expect("key");
    t.update(cx, |v, w, cx| {
        if let Some(sess) = v
            .snapshot
            .pr_details
            .get(&ext_key)
            .and_then(|d| d.session.as_ref())
        {
            v.dispatch(
                super::UserAction::StopSession {
                    target: riposte_app::agent::SessionTarget {
                        pr_key: ext_key.clone(),
                        session_id: sess.session.session_id.clone(),
                    },
                },
                w,
                cx,
            );
        }
    });
    t.wait(cx, |v, _| {
        v.snapshot
            .pr_details
            .get(&ext_key)
            .and_then(|d| d.session.as_ref())
            .is_none_or(|s| s.session.stopped)
    });

    // Configure an overview-only external fork PR with viewer_permission = None.
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.is_demo = false;
        let d = s.pr_details.get_mut(&ext_key).expect("detail 118");
        d.session = None;
        d.open_hold = None;
        d.open_question = None;
        d.pull_request.detail_loaded = false;
        d.pull_request.viewer_permission = None;
        d.pull_request.author_association = Some(AuthorAssociation::FirstTimeContributor);
        d.pull_request.is_cross_repository = true;
        if let Some(item) = s.board.items.iter_mut().find(|i| i.key == ext_key) {
            item.viewer_can_land = false;
            item.is_external_contributor = true;
        }
        v.receive(Arc::new(s), w, cx);
        v.act(super::Intent::Select(ext_key.clone()), w, cx);
    });
    t.draw(cx);

    // Switch finish to Auto and open the Launch confirmation dialog.
    t.click(cx, "Auto");
    t.click(cx, "Start Attack");
    t.draw(cx);

    // Must block Start with Auto, refuse `y` and `can_submit`, and offer Refresh permissions.
    t.update(cx, |v, w, _| {
        assert!(matches!(
            &v.dialog,
            Some(Dialog::Launch(k, WorkflowKind::Attack, _)) if k == &ext_key
        ));
        let modal = w.within("dialog-card");
        assert!(modal.try_find("Start with Auto").is_none());
        assert!(modal.try_find("Refresh permissions").is_some());
        let d = v.current().expect("current");
        let super::Intent::Send(auto_action) = super::decisions::launch(
            &ext_key,
            WorkflowKind::Attack,
            Some(d.next_launch.provider),
            FinishMode::Auto,
        ) else {
            panic!("expected launch action");
        };
        assert!(!v.can_submit(&auto_action));
    });

    t.keys(cx, "y");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(v.current().expect("current").session.is_none());
        assert!(matches!(
            &v.dialog,
            Some(Dialog::Launch(k, WorkflowKind::Attack, _)) if k == &ext_key
        ));
    });

    // Clicking Refresh permissions keeps Dialog::Launch open while details load.
    t.click(cx, "Refresh permissions");
    t.draw(cx);
    t.update(cx, |v, _, _| {
        assert!(matches!(
            &v.dialog,
            Some(Dialog::Launch(k, WorkflowKind::Attack, _)) if k == &ext_key
        ));
    });

    // Once refreshed details arrive with Read permission, dialog offers Start with Auto
    // promising approval only (not merge).
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.is_demo = false;
        let d = s.pr_details.get_mut(&ext_key).expect("detail 118");
        d.session = None;
        d.open_hold = None;
        d.open_question = None;
        d.pull_request.detail_loaded = true;
        d.pull_request.author_association = Some(AuthorAssociation::FirstTimeContributor);
        d.pull_request.is_cross_repository = true;
        d.pull_request.viewer_permission = Some(ViewerPermission::Read);
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        let modal = w.within("dialog-card");
        assert!(modal.try_find("Refresh permissions").is_none());
        assert!(modal.try_find("Start with Auto").is_some());
        assert!(!super::launcher::can_land_for_workflow(
            &v.snapshot,
            &v.snapshot.pr_details.get(&ext_key).unwrap().pull_request,
            WorkflowKind::Attack,
        ));
    });

    // If refreshed details instead report Write permission, dialog reflects approve and merge
    // and confirming launches Attack with Auto.
    t.update(cx, |v, w, cx| {
        let mut s = (*v.snapshot).clone();
        s.is_demo = false;
        let d = s.pr_details.get_mut(&ext_key).expect("detail 118");
        d.pull_request.detail_loaded = true;
        d.pull_request.author_association = Some(AuthorAssociation::FirstTimeContributor);
        d.pull_request.is_cross_repository = true;
        d.pull_request.viewer_permission = Some(ViewerPermission::Write);
        v.receive(Arc::new(s), w, cx);
    });
    t.draw(cx);
    t.update(cx, |v, w, _| {
        let modal = w.within("dialog-card");
        assert!(modal.try_find("Start with Auto").is_some());
        assert!(super::launcher::can_land_for_workflow(
            &v.snapshot,
            &v.snapshot.pr_details.get(&ext_key).unwrap().pull_request,
            WorkflowKind::Attack,
        ));
    });
    t.click(cx, "Start with Auto");
    t.wait(cx, |v, _| {
        v.current().unwrap().session.as_ref().is_some_and(|s| {
            s.session.role == riposte_core::agent::Role::Reviewer
                && s.session.finish_mode == FinishMode::Auto
        })
    });
}
