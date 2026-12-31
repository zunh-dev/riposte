use super::*;
use gpui_cn::terminal::{TerminalColors, frame::Rgb};

#[derive(Clone, Copy)]
pub struct Palette {
    pub paper: u32,
    pub side: u32,
    pub chrome: u32,
    pub hover: u32,
    pub button: u32,
    pub button_hover: u32,
    pub cut: u32,
    pub ink: u32,
    pub second: u32,
    pub sub: u32,
    pub accent: u32,
    pub fill: u32,
    pub on_fill: u32,
    pub tint: u32,
    pub soft: u32,
    pub rim: u32,
    pub good: u32,
    pub need: u32,
    pub gold: u32,
    pub bad: u32,
    pub term: u32,
    pub ansi: [u32; 16],
}

pub const LIGHT: Palette = Palette {
    paper: 0xffffff,
    side: 0xf6f7fa,
    chrome: 0xfbfbfc,
    hover: 0xeceef3,
    button: 0xe7e9f1,
    button_hover: 0xdfe2ec,
    cut: 0xe1e3e9,
    ink: 0x1a1d27,
    second: 0x424854,
    sub: 0x555d6d,
    accent: 0x454bb6,
    fill: 0x5154ca,
    on_fill: 0xffffff,
    tint: 0xe9ebff,
    soft: 0xf4f5ff,
    rim: 0xc9cdf9,
    good: 0x0d694d,
    need: 0x784c07,
    gold: 0xfff0cc,
    bad: 0xaa3036,
    term: 0xf7f8fb,
    ansi: [
        0x1a1d27, 0xaa3036, 0x0d694d, 0x785319, 0x454bb6, 0x803c9a, 0x116375, 0x535967, 0x5a6170,
        0x9a3521, 0x196335, 0x774700, 0x3157aa, 0x883785, 0x106371, 0x282e38,
    ],
};
pub const DARK: Palette = Palette {
    paper: 0x1b1c21,
    side: 0x15161a,
    chrome: 0x1f2025,
    hover: 0x292b33,
    button: 0x343743,
    button_hover: 0x3b3e4b,
    cut: 0x343640,
    ink: 0xf2f3f7,
    second: 0xd1d3df,
    sub: 0xadb4c6,
    accent: 0xb6baff,
    fill: 0xaeb3ff,
    on_fill: 0x151736,
    tint: 0x2a2d49,
    soft: 0x222436,
    rim: 0x444a78,
    good: 0x76dbb3,
    need: 0xffd07a,
    gold: 0x45341c,
    bad: 0xff9c98,
    term: 0x111217,
    ansi: [
        0xa0a5b1, 0xff9c98, 0x76dbb3, 0xeaca91, 0xb6baff, 0xd4a9ed, 0x80ccde, 0xd1d3df, 0xadb4c6,
        0xffafa9, 0x93e2ac, 0xeed6aa, 0xa7c7ff, 0xe2bcff, 0x98e7e5, 0xf2f3f7,
    ],
};
fn vt(c: u32) -> Rgb {
    Rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}
impl Palette {
    pub fn get(cx: &App) -> Self {
        if Theme::global(cx).is_dark() {
            DARK
        } else {
            LIGHT
        }
    }
    pub fn is_dark(self) -> bool {
        self.paper == DARK.paper
    }
    pub fn terminal(self) -> TerminalColors {
        let mut colors = TerminalColors::new(vt(self.ink), vt(self.term))
            .with_cursor(vt(self.accent))
            .with_selection(vt(self.fill), vt(self.on_fill));
        for (i, c) in self.ansi.iter().enumerate() {
            colors = colors.with_palette_entry(i as u8, vt(*c));
        }
        colors
    }
}

pub fn row() -> Div {
    div().flex().flex_row().items_center().min_w_0()
}
pub fn col() -> Div {
    div().flex().flex_col().min_w_0()
}
pub fn space() -> Div {
    div().flex_1()
}
pub fn line_height(size: f32) -> Pixels {
    px(size + 6.)
}
pub fn label(s: impl AsRef<str>, size: f32, color: u32) -> Div {
    div()
        .text_size(px(size))
        .line_height(line_height(size))
        .text_color(rgb(color))
        .child(clean(s.as_ref()))
}
pub fn bold(s: impl AsRef<str>, size: f32, color: u32) -> Div {
    label(s, size, color).font_weight(FontWeight::SEMIBOLD)
}
pub fn mono(s: impl AsRef<str>, size: f32, color: u32) -> Div {
    label(s, size, color).font_family("JetBrains Mono")
}
pub fn chip(s: impl AsRef<str>, fg: u32, bg: u32) -> Div {
    bold(s, 11.5, fg)
        .px(px(7.))
        .py(px(1.))
        .bg(rgb(bg))
        .rounded(px(6.))
        .flex_shrink_0()
}
pub fn line(c: Palette) -> Div {
    div().h(px(1.)).bg(rgb(c.cut)).w_full().flex_shrink_0()
}

pub const ACTION_HEIGHT: Pixels = px(32.);

// An inset border makes one fill look shorter even when the hit areas match.
fn button_frame() -> Div {
    row()
        .h(ACTION_HEIGHT)
        .flex_shrink_0()
        .justify_center()
        .px(px(12.))
        .rounded(px(7.))
        .gap(px(8.))
}

pub fn action_body(c: Palette) -> Div {
    button_frame()
        .bg(rgb(c.button))
        .hover(|e| e.bg(rgb(c.button_hover)))
}

pub fn primary_body(c: Palette) -> Div {
    button_frame().bg(rgb(c.fill))
}

/// Applies a crisp one-shot fade + optional vertical micro-slide on mount, keyed on `id`.
///
/// Completely bypassed when reduced motion is active (`Theme::holds_still(cx)`).
pub fn maybe_enter<E: IntoElement + Styled + 'static>(
    el: E,
    id: impl Into<ElementId>,
    duration_ms: u64,
    slide_y_px: f32,
    cx: &App,
) -> AnyElement {
    if Theme::holds_still(cx) {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(std::time::Duration::from_millis(duration_ms))
            .with_easing(gpui_kit::base::animation::ease_out_cubic),
        move |e, delta| {
            let e = e.opacity(delta);
            if slide_y_px.abs() > f32::EPSILON {
                e.relative().top(px(slide_y_px * (1.0 - delta)))
            } else {
                e
            }
        },
    )
    .into_any_element()
}

/// Quiet 6 px live status dot shared by PR cards and the Active sessions strip.
///
/// Breathes smoothly while `breathing` is true and motion is enabled; renders as a calm steady
/// dot when `Watching`, `NeedsYou`, or reduced motion is active.
pub fn live_dot(
    id: impl Into<ElementId>,
    color: u32,
    breathing: bool,
    muted: bool,
    cx: &App,
) -> AnyElement {
    let dot = div()
        .size(px(6.))
        .rounded_full()
        .flex_shrink_0()
        .bg(rgb(color));
    if !breathing || Theme::holds_still(cx) {
        return if muted {
            dot.opacity(0.62).into_any_element()
        } else {
            dot.into_any_element()
        };
    }
    dot.with_animation(
        id,
        Animation::new(std::time::Duration::from_millis(1800))
            .repeat()
            .with_easing(gpui_kit::bounce(gpui_kit::ease_in_out)),
        |e, delta| e.opacity(0.35 + 0.65 * delta),
    )
    .into_any_element()
}

impl Inbox {
    fn button_hint(&self, action: &Intent) -> Option<String> {
        use Intent::*;
        let key = match action {
            Show(Dialog::Launch(_, kind, _)) => {
                return Some(self.launch_hint(*kind, true)).filter(|k| !k.is_empty());
            }
            Send(UserAction::StartWorkflow {
                workflow,
                finish_override: Some(FinishMode::Hold),
                ..
            }) => return Some(self.launch_hint(*workflow, false)).filter(|k| !k.is_empty()),
            Show(Dialog::Hold { defer: true, .. }) => Binding::NotYet,
            Show(Dialog::Hold { .. }) => Binding::GoAhead,
            Show(Dialog::Merge { .. }) => Binding::Merge,
            Show(Dialog::Ask(..)) => Binding::Main,
            Show(Dialog::Picker(..)) => Binding::PickAgent,
            Send(UserAction::StopSession { .. }) => Binding::ConfirmStop,
            Send(UserAction::MergePullRequest { .. }) => Binding::Confirm,
            Send(UserAction::DecideHold { request })
                if matches!(request.decision, riposte_app::store::HoldDecision::Go) =>
            {
                Binding::Confirm
            }
            Send(UserAction::DecideHold { request }) => {
                let riposte_app::store::HoldDecision::NotYet { note: Some(note) } =
                    &request.decision
                else {
                    return None;
                };
                let index = decisions::PRESETS.iter().position(|v| *v == note)?;
                *keys::OPTIONS.get(index)?
            }
            Send(UserAction::StartWorkflow {
                finish_override: Some(FinishMode::Auto),
                ..
            })
            | ConfirmQuit => Binding::Confirm,
            Send(UserAction::AnswerQuestion { request })
                if matches!(
                    request.answer,
                    riposte_core::agent::QuestionAnswer::Delegated
                ) =>
            {
                Binding::Delegate
            }
            Send(UserAction::Refresh { force_pr: None }) => Binding::Refresh,
            Send(UserAction::OpenReport { .. }) => Binding::OpenReport,
            Send(UserAction::WriteReport { .. }) => Binding::WriteReport,
            Pick(_, None) => Binding::ResetAgent,
            Week => Binding::Week,
            Cancel => Binding::Back,
            _ => return None,
        };
        Some(self.hint(key))
    }

    pub fn control(
        &self,
        id: impl Into<SharedString>,
        body: Div,
        action: Intent,
        cx: &Context<Self>,
    ) -> gpui_kit::base::ObservedElement<Stateful<Div>> {
        let id = id.into();
        let format_tip = |label: &str, key: String| {
            if key.is_empty() {
                label.to_owned()
            } else {
                format!("{label}   {key}")
            }
        };
        let hint = self.button_hint(&action);
        let live_refresh_tip =
            matches!(action, Intent::Send(UserAction::Refresh { force_pr: None }));
        let tip = if live_refresh_tip {
            None
        } else {
            match &action {
                Intent::Theme(_) | Intent::Show(Dialog::Session(_)) => Some(id.to_string()),
                Intent::Show(Dialog::Help) => {
                    Some(format_tip("Keyboard shortcuts", self.hint(Binding::Help)))
                }
                Intent::Show(Dialog::Notices) => {
                    Some(format_tip("Notifications", self.hint(Binding::Notices)))
                }
                Intent::Cancel if id.as_ref() == "Notifications" => {
                    Some(format_tip("Close notifications", self.hint(Binding::Back)))
                }
                Intent::Show(Dialog::Settings) => Some(
                    if cfg!(target_os = "macos") {
                        "Settings   ⌘,"
                    } else {
                        "Settings   Ctrl+,"
                    }
                    .into(),
                ),
                Intent::Show(Dialog::Commands) => Some("Open command palette".into()),
                Intent::ClearSearch => Some("Clear search".into()),
                Intent::Preferences(settings::Action::Save) => Some(
                    if cfg!(target_os = "macos") {
                        "Save changes   ⌘S"
                    } else {
                        "Save changes   Ctrl+S"
                    }
                    .into(),
                ),
                Intent::SetWeek(true) => {
                    (!self.week).then(|| format_tip("Week", self.hint(Binding::Week)))
                }
                Intent::SetWeek(false) => self
                    .week
                    .then(|| format_tip("Inbox", self.hint(Binding::Week))),
                Intent::Send(UserAction::OpenBrowser { .. }) => {
                    Some(format_tip("Open in browser", self.hint(Binding::Browser)))
                }
                Intent::Send(UserAction::OpenCommit { .. }) => Some("View commit on GitHub".into()),
                _ => hint
                    .filter(|k| !k.is_empty())
                    .map(|k| format!("{id}   {k}")),
            }
        };
        let weak_entity = live_refresh_tip.then(|| cx.entity().downgrade());
        body.id(id)
            .when_some(weak_entity, |e, entity| {
                e.tooltip(move |_, cx| {
                    let text = entity
                        .upgrade()
                        .map(|inbox| inbox.read(cx).refresh_tooltip(cx))
                        .unwrap_or_else(|| "Refresh".into());
                    gpui_cn::Tooltip::build(text, cx)
                })
            })
            .when_some(tip, |e, text| {
                e.tooltip(move |_, cx| gpui_cn::Tooltip::build(text.clone(), cx))
            })
            .test_support()
            .cursor_pointer()
            .active(|e| e.opacity(0.78))
            .on_click(cx.listener(move |this, _, w, cx| {
                cx.stop_propagation();
                this.act(action.clone(), w, cx);
            }))
    }
    pub fn close_icon_button_sized(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        box_size: Pixels,
        glyph_size: f32,
        radius: Pixels,
        cx: &Context<Self>,
    ) -> gpui_kit::base::ObservedElement<Stateful<Div>> {
        let c = self.colors;
        let id = id.into();
        let label = label.into();
        let hint = self.hint(Binding::Back);
        let tip = if hint.is_empty() {
            label.to_string()
        } else {
            format!("{label}   {hint}")
        };
        row()
            .size(box_size)
            .flex_shrink_0()
            .rounded(radius)
            .justify_center()
            .hover(|e| e.bg(rgb(c.hover)))
            .child(Glyph::Close.draw(glyph_size, c.sub))
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .tooltip(move |_, cx| gpui_cn::Tooltip::build(tip.clone(), cx))
            .test_support()
            .cursor_pointer()
            .active(|e| e.opacity(0.78))
            .on_click(cx.listener(|this, _, w, cx| {
                cx.stop_propagation();
                this.act(Intent::Cancel, w, cx);
            }))
    }
    pub fn close_icon_button(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        cx: &Context<Self>,
    ) -> gpui_kit::base::ObservedElement<Stateful<Div>> {
        self.close_icon_button_sized(id, label, ACTION_HEIGHT, 16., px(7.), cx)
    }
    pub fn disabled_close_icon_button(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        reason: &'static str,
    ) -> gpui_kit::base::Button {
        let c = self.colors;
        gpui_kit::base::Button::new(id.into())
            .disabled(true)
            .focusable(false)
            .accessibility_label(label)
            .size(ACTION_HEIGHT)
            .flex_shrink_0()
            .rounded(px(7.))
            .opacity(0.35)
            .tooltip(move |_, cx| gpui_cn::Tooltip::build(reason, cx))
            .child(Glyph::Close.draw(16., c.sub))
    }
    pub fn button(
        &self,
        title: impl AsRef<str>,
        action: Intent,
        cx: &Context<Self>,
    ) -> gpui_kit::base::ObservedElement<Stateful<Div>> {
        let c = self.colors;
        let title = clean(title.as_ref());
        self.control(
            title.clone(),
            action_body(c).child(bold(title, 13., c.second).whitespace_nowrap()),
            action,
            cx,
        )
    }
    pub fn primary(
        &self,
        title: &str,
        action: Intent,
        cx: &Context<Self>,
    ) -> gpui_kit::base::ObservedElement<Stateful<Div>> {
        let c = self.colors;
        self.control(
            title.to_owned(),
            primary_body(c).child(bold(title, 13., c.on_fill).whitespace_nowrap()),
            action,
            cx,
        )
    }
    pub fn link(
        &self,
        title: impl AsRef<str>,
        action: Intent,
        cx: &Context<Self>,
    ) -> gpui_kit::base::ObservedElement<Stateful<Div>> {
        let title = clean(title.as_ref());
        let c = self.colors;
        self.control(
            title.clone(),
            row()
                .h(ACTION_HEIGHT)
                .flex_shrink_0()
                .px(px(6.))
                .rounded(px(7.))
                .hover(|e| e.bg(rgb(c.hover)))
                .child(bold(title, 12.5, c.accent).whitespace_nowrap()),
            action,
            cx,
        )
    }
}
