//! Interactive desktop panels (64 columns) and full-surface phone sheets.
//!
//! Implements Question, Editor, Go ahead, Not yet, Agent picker, Find, Help, Stop, Notices,
//! Phone Menu, and Week (`docs/design.md#decisions-and-tools`).

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use riposte_app::agent::{ProviderReadinessState, ProviderSource};
use riposte_app::backend::DashboardSnapshot;
use riposte_app::config::{FocusContext, KeyAction, KeyCode, Keymap};
use riposte_core::agent::{AgentProvider, HoldActionKind, Role, TerminalPrompt, WorkflowKind};
use riposte_core::board::AttentionGroup;
use riposte_core::clean::{clean_multiline, clean_single_line};
use riposte_core::pull::PrKey;
use unicode_segmentation::UnicodeSegmentation;

use crate::interaction::{
    DirectMergeModalState, FindFilter, GoAheadModalState, HelpModalState, InFlightActionKey,
    ModalFrame, ModalKind, NOT_YET_PRESETS, NotYetModalState, NoticesModalState, PhoneMenuAction,
    PickerModalState, QuestionModalState, SearchModalState, StopModalState, TextEditorState,
};
use crate::theme::{EMOJI_ASKS, Theme, ThemeRole};
use crate::views::{
    BoardLayout, HitLayer, HitMap, HitTarget, LayoutBreakpoint, ModalScrollUpdate, OverlayContext,
    PhoneCardLayout, RenderedRowLine, RepoDisplayContext, StyledRun, ViewContext, active_team_key,
    draw_box, draw_group_heading, draw_horizontal_border, draw_phone_card_slice_frame_with_meta,
    draw_row_line, format_all_keys, format_key_cap, format_key_cap_with_glyphs, format_local_hhmm,
    format_primary_key, hold_verification_notice, layout_done_pr_lines_with_repos,
    layout_open_pr_lines_with_repos, layout_phone_card_styled, put_str_clipped,
    render_phone_header_with_feedback, render_phone_header_zones_on_layer,
    resolve_phone_detail_pages, truncate_to_width, visible_board_items_filtered,
    wrap_text_to_width,
};

const DESKTOP_PANEL_WIDTH: u16 = 64;

/// Output of rendering the topmost modal layer onto the frame buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModalRenderOutput {
    /// Outer cell rectangle occupied by this modal/sheet.
    pub panel_rect: Rect,
    /// Resolved scroll bounds and end-of-content visibility flags.
    pub scroll: ModalScrollUpdate,
    /// Active text insertion caret position when an Editor or Search field is active.
    pub cursor: Option<(u16, u16)>,
}

/// Renders `modal` on top of the desktop board (preserving `layout.notices` above!) or replacing
/// the active phone surface (`layout.frame`), recording strictly [`HitLayer::Overlay`] hit targets.
#[allow(clippy::too_many_lines)]
pub fn render_top_modal(
    buf: &mut Buffer,
    layout: BoardLayout,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let is_phone = layout.breakpoint == LayoutBreakpoint::Narrow;
    match &modal.kind {
        ModalKind::Question(q) => {
            if is_phone {
                render_phone_question(buf, layout.frame, snapshot, ctx, overlay, modal, q, hit_map)
            } else {
                render_desktop_question(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    q,
                    hit_map,
                )
            }
        }
        ModalKind::GoAhead(ga) => {
            if is_phone {
                render_phone_go_ahead(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    ga,
                    hit_map,
                )
            } else {
                render_desktop_go_ahead(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    ga,
                    hit_map,
                )
            }
        }
        ModalKind::DirectMerge(dm) => {
            if is_phone {
                render_phone_direct_merge(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    dm,
                    hit_map,
                )
            } else {
                render_desktop_direct_merge(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    dm,
                    hit_map,
                )
            }
        }
        ModalKind::NotYet(ny) => {
            if is_phone {
                render_phone_not_yet(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    ny,
                    hit_map,
                )
            } else {
                render_desktop_not_yet(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    ny,
                    hit_map,
                )
            }
        }
        ModalKind::Picker(pk) => {
            if is_phone {
                render_phone_picker(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    pk,
                    hit_map,
                )
            } else {
                render_desktop_picker(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    pk,
                    hit_map,
                )
            }
        }
        ModalKind::Search(sr) => {
            if is_phone {
                render_phone_search(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    sr,
                    hit_map,
                )
            } else {
                render_desktop_search(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    sr,
                    hit_map,
                )
            }
        }
        ModalKind::Help(hp) => {
            if is_phone {
                render_phone_help(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    hp,
                    hit_map,
                )
            } else {
                render_desktop_help(buf, layout.frame, snapshot, ctx, modal, hp, hit_map)
            }
        }
        ModalKind::Stop(st) => {
            if is_phone {
                render_phone_stop(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    st,
                    hit_map,
                )
            } else {
                render_desktop_stop(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    st,
                    hit_map,
                )
            }
        }
        ModalKind::Notices(nt) => {
            if is_phone {
                render_phone_notices_sheet(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    nt,
                    hit_map,
                )
            } else {
                render_desktop_notices_sheet(
                    buf,
                    layout.frame,
                    snapshot,
                    ctx,
                    overlay,
                    modal,
                    nt,
                    hit_map,
                )
            }
        }
        ModalKind::PhoneMenu => {
            render_phone_menu(buf, layout.frame, snapshot, ctx, overlay, modal, hit_map)
        }
        ModalKind::Week(_) => {
            crate::week_view::render_week_view(buf, layout, snapshot, ctx, overlay, modal, hit_map)
        }
    }
}

// ---------------------------------------------------------------------------
// Generic desktop panel line/hit model & renderer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct PanelHitSpan {
    start_col: usize,
    width: usize,
    target: HitTarget,
}

#[derive(Debug, Clone)]
enum PanelRow {
    Blank,
    Rule,
    Runs {
        runs: Vec<StyledRun>,
        hits: Vec<PanelHitSpan>,
        /// Optional whole-row hit target (merged across contiguous rows sharing the same target).
        row_target: Option<HitTarget>,
        /// Optional insertion caret column offset within the content width.
        caret_col: Option<usize>,
    },
    PrPreview {
        pr_key: PrKey,
        line: RenderedRowLine,
    },
    GroupHeader {
        group: AttentionGroup,
        count: usize,
    },
}

impl PanelRow {
    fn single(text: String, style: Style) -> Self {
        Self::Runs {
            runs: vec![StyledRun { text, style }],
            hits: Vec::new(),
            row_target: None,
            caret_col: None,
        }
    }

    fn single_with_target(text: String, style: Style, target: Option<HitTarget>) -> Self {
        Self::Runs {
            runs: vec![StyledRun { text, style }],
            hits: Vec::new(),
            row_target: target,
            caret_col: None,
        }
    }
}

fn clear_rect(buf: &mut Buffer, rect: Rect) {
    let style = Style::default();
    for y in rect.y..rect.bottom().min(buf.area.bottom()) {
        for x in rect.x..rect.right().min(buf.area.right()) {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
                cell.set_symbol(" ").set_style(style);
            }
        }
    }
}

fn compute_desktop_panel_rect(
    frame_area: Rect,
    content_rows: usize,
    anchor_rect: Option<Rect>,
) -> Rect {
    let max_w = frame_area
        .width
        .saturating_sub(2)
        .max(20)
        .min(frame_area.width);
    let w = DESKTOP_PANEL_WIDTH.min(max_w);
    let max_h = frame_area
        .height
        .saturating_sub(2)
        .max(4)
        .min(frame_area.height);
    let desired_h = u16::try_from(content_rows.saturating_add(2)).unwrap_or(max_h);
    let h = desired_h.clamp(4.min(frame_area.height), max_h);

    if let Some(anchor) = anchor_rect {
        let min_x = frame_area.x.saturating_add(1);
        let max_x = frame_area
            .right()
            .saturating_sub(w.saturating_add(1))
            .max(min_x);
        let clamped_x = anchor.x.clamp(min_x, max_x);

        // Anchor below trigger if it fits, otherwise above trigger if it fits, else centered.
        if anchor.bottom().saturating_add(h) <= frame_area.bottom() {
            return Rect::new(clamped_x, anchor.bottom(), w, h);
        }
        if anchor.y >= frame_area.y.saturating_add(h) {
            return Rect::new(clamped_x, anchor.y.saturating_sub(h), w, h);
        }
    }

    let x = frame_area.x + frame_area.width.saturating_sub(w) / 2;
    let y = frame_area.y + frame_area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_desktop_panel(
    buf: &mut Buffer,
    frame_area: Rect,
    title: &str,
    title_role: ThemeRole,
    title_underlined: bool,
    rows: &[PanelRow],
    scroll_req: usize,
    anchor_rect: Option<Rect>,
    auto_scopes_end_idx: Option<usize>,
    theme: &Theme,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let g = theme.glyphs();
    let rect = compute_desktop_panel_rect(frame_area, rows.len(), anchor_rect);
    clear_rect(buf, rect);

    let border_role = if title_role == ThemeRole::NeedsYou {
        ThemeRole::NeedsYou
    } else {
        ThemeRole::Lines
    };
    let border_style = theme.style(border_role);
    draw_box(buf, rect, border_style, g);

    // Top heading: `╭─ {title} ───╮`.
    if rect.width >= 6 {
        let mut title_style = theme.bold(title_role);
        if title_underlined {
            title_style = theme.sanitize_style(title_style.add_modifier(Modifier::UNDERLINED));
        }
        let max_title_w = usize::from(rect.width).saturating_sub(6);
        let fitted = truncate_to_width(title, max_title_w, theme);
        let mut tx = put_str_clipped(
            buf,
            rect.x + 2,
            rect.y,
            rect.right().saturating_sub(2),
            " ",
            theme.style(ThemeRole::Text),
            theme,
        );
        tx = put_str_clipped(
            buf,
            tx,
            rect.y,
            rect.right().saturating_sub(2),
            &fitted,
            title_style,
            theme,
        );
        let _ = put_str_clipped(
            buf,
            tx,
            rect.y,
            rect.right().saturating_sub(2),
            " ",
            theme.style(ThemeRole::Text),
            theme,
        );
    }

    let inner = Rect::new(
        rect.x.saturating_add(2),
        rect.y.saturating_add(1),
        rect.width.saturating_sub(4),
        rect.height.saturating_sub(2),
    );
    let view_h = usize::from(inner.height);
    let max_scroll = rows.len().saturating_sub(view_h);
    let scroll = scroll_req.min(max_scroll);
    let visible_end = (scroll + view_h).min(rows.len());
    let reached_end = visible_end >= rows.len();
    let auto_scopes_reached_end = auto_scopes_end_idx.is_some_and(|end_idx| visible_end > end_idx);
    let page_step = view_h.saturating_sub(1).max(1);

    let mut cursor = None;
    let mut merged_row_hit: Option<(HitTarget, u16, u16)> = None;
    let flush_row_hit = |pending: &mut Option<(HitTarget, u16, u16)>, hit_map: &mut HitMap| {
        if let Some((target, start_y, h)) = pending.take() {
            hit_map.push_clipped(
                HitLayer::Overlay,
                Rect::new(inner.x, start_y, inner.width, h),
                inner,
                target,
            );
        }
    };

    for (offset, row) in rows[scroll..visible_end].iter().enumerate() {
        let y = inner.y + u16::try_from(offset).unwrap_or(0);
        match row {
            PanelRow::Blank => {
                flush_row_hit(&mut merged_row_hit, hit_map);
            }
            PanelRow::Rule => {
                flush_row_hit(&mut merged_row_hit, hit_map);
                draw_horizontal_border(
                    buf,
                    rect.x,
                    y,
                    rect.width,
                    g.tee_left,
                    g.h_rule,
                    g.tee_right,
                    border_style,
                    theme,
                );
            }
            PanelRow::GroupHeader { group, count } => {
                flush_row_hit(&mut merged_row_hit, hit_map);
                draw_group_heading(
                    buf,
                    rect.x + 1,
                    y,
                    rect.width.saturating_sub(2),
                    *group,
                    *count,
                    theme,
                );
            }
            PanelRow::PrPreview { pr_key, line } => {
                draw_row_line(
                    buf,
                    rect.x + 1,
                    y,
                    rect.width.saturating_sub(2),
                    line,
                    theme,
                );
                let target = HitTarget::SearchPreviewRow {
                    pr_key: pr_key.clone(),
                };
                match &mut merged_row_hit {
                    Some((prev, _, h)) if prev == &target => {
                        *h = h.saturating_add(1);
                    }
                    _ => {
                        flush_row_hit(&mut merged_row_hit, hit_map);
                        merged_row_hit = Some((target, y, 1));
                    }
                }
            }
            PanelRow::Runs {
                runs,
                hits,
                row_target,
                caret_col,
            } => {
                let mut cur_x = inner.x;
                for run in runs {
                    cur_x =
                        put_str_clipped(buf, cur_x, y, inner.right(), &run.text, run.style, theme);
                }
                if let Some(c_off) = caret_col {
                    let cx = inner
                        .x
                        .saturating_add(u16::try_from(*c_off).unwrap_or(0))
                        .min(inner.right().saturating_sub(1));
                    cursor = Some((cx, y));
                }
                if let Some(target) = row_target {
                    match &mut merged_row_hit {
                        Some((prev, _, h)) if prev == target => {
                            *h = h.saturating_add(1);
                        }
                        _ => {
                            flush_row_hit(&mut merged_row_hit, hit_map);
                            merged_row_hit = Some((target.clone(), y, 1));
                        }
                    }
                } else {
                    flush_row_hit(&mut merged_row_hit, hit_map);
                }
                for hspan in hits {
                    let hx = inner
                        .x
                        .saturating_add(u16::try_from(hspan.start_col).unwrap_or(0));
                    let hw = u16::try_from(hspan.width).unwrap_or(0);
                    hit_map.push_clipped(
                        HitLayer::Overlay,
                        Rect::new(hx, y, hw, 1),
                        inner,
                        hspan.target.clone(),
                    );
                }
            }
        }
    }
    flush_row_hit(&mut merged_row_hit, hit_map);

    // Scroll overflow indicator on bottom border when content overflows.
    if max_scroll > 0 && rect.width >= 18 {
        let ind = match (scroll > 0, !reached_end) {
            (true, true) => format!(" {}{} ", g.arrow_up, g.arrow_down),
            (true, false) => format!(" {} ", g.arrow_up),
            (false, true) => format!(" {} ", g.arrow_down),
            (false, false) => String::new(),
        };
        if !ind.is_empty() {
            let iw = u16::try_from(theme.display_width(&ind)).unwrap_or(0);
            let ix = rect.right().saturating_sub(2 + iw);
            put_str_clipped(
                buf,
                ix,
                rect.bottom().saturating_sub(1),
                rect.right().saturating_sub(1),
                &ind,
                theme.style(ThemeRole::Quiet),
                theme,
            );
        }
    }

    ModalRenderOutput {
        panel_rect: rect,
        scroll: ModalScrollUpdate {
            scroll,
            max_scroll,
            page_step,
            next_page: (!reached_end).then(|| scroll.saturating_add(page_step).min(max_scroll)),
            prev_page: (scroll > 0).then(|| scroll.saturating_sub(page_step)),
            reached_end,
            auto_scopes_reached_end,
        },
        cursor,
    }
}

// ---------------------------------------------------------------------------
// Generic phone sheet block renderer (3-row header + page-aligned 3-row buttons)
// ---------------------------------------------------------------------------

enum PhoneSheetBlock {
    Prose {
        runs: Vec<StyledRun>,
        inset_one: bool,
        centered: bool,
        caret_col: Option<usize>,
        hit: Option<HitTarget>,
    },
    Blank,
    Rule,
    Button {
        label: String,
        role: ThemeRole,
        bold: bool,
        target: Option<HitTarget>,
    },
    GroupHeader {
        group: AttentionGroup,
        count: usize,
    },
    PrCard {
        pr_key: PrKey,
        card: PhoneCardLayout,
        selected: bool,
    },
}

impl PhoneSheetBlock {
    const fn height(&self) -> usize {
        match self {
            Self::Prose { .. } | Self::Blank | Self::Rule | Self::GroupHeader { .. } => 1,
            Self::Button { .. } => 3,
            Self::PrCard { card, .. } => card.lines.len() + 2,
        }
    }

    fn single_prose(text: String, style: Style) -> Self {
        Self::Prose {
            runs: vec![StyledRun { text, style }],
            inset_one: false,
            centered: false,
            caret_col: None,
            hit: None,
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_phone_sheet(
    buf: &mut Buffer,
    area: Rect,
    title: &str,
    title_role: ThemeRole,
    right_header_meta: Option<&str>,
    blocks: &[PhoneSheetBlock],
    bottom_buttons: &[PhoneSheetBlock],
    scroll_req: usize,
    auto_scopes_end_block: Option<usize>,
    feedback_message: Option<&str>,
    theme: &Theme,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let g = theme.glyphs();
    clear_rect(buf, area);

    if area.width < 12 || area.height < 6 {
        return ModalRenderOutput {
            panel_rect: area,
            scroll: ModalScrollUpdate::default(),
            cursor: None,
        };
    }

    let header = Rect::new(area.x, area.y, area.width, 3);
    let body = Rect::new(
        area.x,
        area.y + 3,
        area.width,
        area.height.saturating_sub(3),
    );
    let line_style = theme.style(ThemeRole::Lines);

    // Combine body blocks and trailing bottom buttons when overflowing; bottom-align when fitting.
    let body_h: usize = blocks.iter().map(PhoneSheetBlock::height).sum();
    let bottom_h: usize = bottom_buttons.iter().map(PhoneSheetBlock::height).sum();
    let view_h = usize::from(body.height);
    let fits_with_bottom_align = body_h + bottom_h <= view_h;

    let all_heights: Vec<usize> = if fits_with_bottom_align {
        blocks.iter().map(PhoneSheetBlock::height).collect()
    } else {
        blocks
            .iter()
            .chain(bottom_buttons.iter())
            .map(PhoneSheetBlock::height)
            .collect()
    };

    let plan = if fits_with_bottom_align {
        crate::views::PhonePagePlan {
            overflowing: false,
            start_block: 0,
            end_block: blocks.len(),
            resolved_scroll: 0,
            max_scroll: 0,
            next_page: None,
            prev_page: None,
        }
    } else {
        resolve_phone_detail_pages(&all_heights, view_h, scroll_req)
    };

    // Draw 3-row phone sheet header (`╭─ {title} ─╮`, nav row, `├───┤`).
    draw_horizontal_border(
        buf,
        header.x,
        header.y,
        header.width,
        g.top_left,
        g.h_rule,
        g.top_right,
        line_style,
        theme,
    );
    let max_tw = usize::from(header.width).saturating_sub(6);
    let fitted_title = truncate_to_width(title, max_tw, theme);
    let mut tx = put_str_clipped(
        buf,
        header.x + 2,
        header.y,
        header.right().saturating_sub(2),
        " ",
        theme.bold(title_role),
        theme,
    );
    tx = put_str_clipped(
        buf,
        tx,
        header.y,
        header.right().saturating_sub(2),
        &fitted_title,
        theme.bold(title_role),
        theme,
    );
    let _ = put_str_clipped(
        buf,
        tx,
        header.y,
        header.right().saturating_sub(2),
        " ",
        theme.bold(title_role),
        theme,
    );

    let nav_y = header.y + 1;
    put_str_clipped(
        buf,
        header.x,
        nav_y,
        header.right(),
        g.v_rule,
        line_style,
        theme,
    );
    put_str_clipped(
        buf,
        header.right().saturating_sub(1),
        nav_y,
        header.right(),
        g.v_rule,
        line_style,
        theme,
    );

    let back_lbl = format!("{} Back", g.arrow_left);
    if let Some(fb) = feedback_message.filter(|s| !s.is_empty()) {
        render_phone_header_with_feedback(
            buf,
            header,
            HitLayer::Overlay,
            fb,
            HitTarget::ModalBack,
            plan.overflowing,
            plan.prev_page.map(|_| HitTarget::ModalPageUp),
            plan.next_page.map(|_| HitTarget::ModalPageDown),
            theme,
            hit_map,
        );
    } else if plan.overflowing {
        let up_lbl = format!("{} more", g.page_up);
        let down_lbl = format!("{} more", g.page_down);
        let zones = [
            (back_lbl.as_str(), Some(HitTarget::ModalBack)),
            (
                up_lbl.as_str(),
                plan.prev_page.map(|_| HitTarget::ModalPageUp),
            ),
            (
                down_lbl.as_str(),
                plan.next_page.map(|_| HitTarget::ModalPageDown),
            ),
        ];
        render_phone_header_zones_on_layer(buf, header, HitLayer::Overlay, &zones, theme, hit_map);
    } else {
        put_str_clipped(
            buf,
            header.x + 2,
            nav_y,
            header.x + header.width / 2,
            &back_lbl,
            theme.style(ThemeRole::Text),
            theme,
        );
        hit_map.push_clipped(
            HitLayer::Overlay,
            Rect::new(header.x, header.y, header.width / 2, header.height),
            header,
            HitTarget::ModalBack,
        );
        if let Some(meta) = right_header_meta {
            let clean = clean_single_line(meta);
            let meta_budget = usize::from(header.width / 2).saturating_sub(2);
            let fitted = truncate_to_width(&clean, meta_budget, theme);
            let mw = u16::try_from(theme.display_width(&fitted)).unwrap_or(0);
            let mx = header.right().saturating_sub(2 + mw);
            put_str_clipped(
                buf,
                mx,
                nav_y,
                header.right().saturating_sub(1),
                &fitted,
                theme.style(ThemeRole::Quiet),
                theme,
            );
        }
    }

    draw_horizontal_border(
        buf,
        header.x,
        header.y + 2,
        header.width,
        g.tee_left,
        g.h_rule,
        g.tee_right,
        line_style,
        theme,
    );

    // Body side rails.
    for y in body.y..body.bottom() {
        put_str_clipped(buf, body.x, y, body.right(), g.v_rule, line_style, theme);
        put_str_clipped(
            buf,
            body.right().saturating_sub(1),
            y,
            body.right(),
            g.v_rule,
            line_style,
            theme,
        );
    }

    let mut cursor = None;
    let draw_block = |buf: &mut Buffer,
                      cur_y: u16,
                      block: &PhoneSheetBlock,
                      cursor: &mut Option<(u16, u16)>,
                      hit_map: &mut HitMap|
     -> u16 {
        let bh = u16::try_from(block.height()).unwrap_or(1);
        if cur_y.saturating_add(bh) > body.bottom() {
            return cur_y;
        }
        match block {
            PhoneSheetBlock::Blank => {}
            PhoneSheetBlock::Rule => {
                draw_horizontal_border(
                    buf,
                    body.x,
                    cur_y,
                    body.width,
                    g.tee_left,
                    g.h_rule,
                    g.tee_right,
                    line_style,
                    theme,
                );
            }
            PhoneSheetBlock::Prose {
                runs,
                inset_one,
                centered,
                caret_col,
                hit,
            } => {
                let inset: u16 = if *inset_one { 1 } else { 2 };
                let left_x = body.x + inset;
                let right_x = body.right().saturating_sub(inset);
                let avail_w = right_x.saturating_sub(left_x);
                let total_w: usize = runs.iter().map(|r| theme.display_width(&r.text)).sum();
                let start_x = if *centered {
                    left_x + avail_w.saturating_sub(u16::try_from(total_w).unwrap_or(avail_w)) / 2
                } else {
                    left_x
                };
                let mut cx = start_x;
                for run in runs {
                    cx = put_str_clipped(buf, cx, cur_y, right_x, &run.text, run.style, theme);
                }
                if let Some(c_off) = caret_col {
                    let cur_x = start_x
                        .saturating_add(u16::try_from(*c_off).unwrap_or(0))
                        .min(right_x.saturating_sub(1));
                    *cursor = Some((cur_x, cur_y));
                }
                if let Some(target) = hit {
                    hit_map.push_clipped(
                        HitLayer::Overlay,
                        Rect::new(left_x, cur_y, avail_w, 1),
                        body,
                        target.clone(),
                    );
                }
            }
            PhoneSheetBlock::Button {
                label,
                role,
                bold,
                target,
            } => {
                let btn_rect = Rect::new(body.x, cur_y, body.width, 3);
                draw_box(buf, btn_rect, line_style, g);
                let fitted =
                    truncate_to_width(label, usize::from(body.width).saturating_sub(4), theme);
                let lw = u16::try_from(theme.display_width(&fitted)).unwrap_or(0);
                let bx = btn_rect.x + btn_rect.width.saturating_sub(lw) / 2;
                let style = if *bold {
                    theme.bold(*role)
                } else {
                    theme.style(*role)
                };
                put_str_clipped(
                    buf,
                    bx,
                    btn_rect.y + 1,
                    btn_rect.right().saturating_sub(1),
                    &fitted,
                    style,
                    theme,
                );
                if let Some(t) = target {
                    hit_map.push_clipped(HitLayer::Overlay, btn_rect, body, t.clone());
                }
            }
            PhoneSheetBlock::GroupHeader { group, count } => {
                draw_group_heading(
                    buf,
                    body.x + 1,
                    cur_y,
                    body.width.saturating_sub(2),
                    *group,
                    *count,
                    theme,
                );
            }
            PhoneSheetBlock::PrCard {
                pr_key,
                card,
                selected,
            } => {
                let card_rect = Rect::new(body.x, cur_y, body.width, bh);
                let b_style = if *selected {
                    theme.style(ThemeRole::Text)
                } else {
                    line_style
                };
                draw_phone_card_slice_frame_with_meta(
                    buf,
                    card_rect,
                    true,
                    true,
                    &card.top_left,
                    &card.top_right,
                    &card.bottom_right,
                    b_style,
                    theme,
                );
                for (i, row_line) in card.lines.iter().enumerate() {
                    let ry = cur_y + 1 + u16::try_from(i).unwrap_or(0);
                    draw_row_line(
                        buf,
                        body.x + 1,
                        ry,
                        body.width.saturating_sub(2),
                        row_line,
                        theme,
                    );
                }
                hit_map.push_clipped(
                    HitLayer::Overlay,
                    card_rect,
                    body,
                    HitTarget::SearchPreviewRow {
                        pr_key: pr_key.clone(),
                    },
                );
            }
        }
        cur_y.saturating_add(bh)
    };

    let mut cur_y = body.y;
    if fits_with_bottom_align {
        for block in blocks {
            cur_y = draw_block(buf, cur_y, block, &mut cursor, hit_map);
        }
        let bottom_total = u16::try_from(bottom_h).unwrap_or(0);
        let mut btn_y = body.bottom().saturating_sub(bottom_total);
        for btn in bottom_buttons {
            btn_y = draw_block(buf, btn_y, btn, &mut cursor, hit_map);
        }
    } else {
        let combined_len = blocks.len() + bottom_buttons.len();
        let end = plan.end_block.min(combined_len);
        for idx in plan.start_block..end {
            let block = if idx < blocks.len() {
                &blocks[idx]
            } else {
                &bottom_buttons[idx - blocks.len()]
            };
            cur_y = draw_block(buf, cur_y, block, &mut cursor, hit_map);
        }
    }

    let total_blocks = if fits_with_bottom_align {
        blocks.len()
    } else {
        blocks.len() + bottom_buttons.len()
    };
    let reached_end = fits_with_bottom_align || plan.end_block >= total_blocks;
    let auto_scopes_reached_end = auto_scopes_end_block
        .is_some_and(|end_idx| fits_with_bottom_align || plan.end_block > end_idx);

    ModalRenderOutput {
        panel_rect: area,
        scroll: ModalScrollUpdate {
            scroll: plan.resolved_scroll,
            max_scroll: plan.max_scroll,
            page_step: view_h.saturating_sub(1).max(1),
            next_page: plan.next_page,
            prev_page: plan.prev_page,
            reached_end,
            auto_scopes_reached_end,
        },
        cursor,
    }
}

// ---------------------------------------------------------------------------
// Helper builders for desktop buttons and inline editors
// ---------------------------------------------------------------------------

fn build_editor_row(
    label: &str,
    editor: &TextEditorState,
    inner_w: usize,
    read_only: bool,
    theme: &Theme,
) -> PanelRow {
    let g = theme.glyphs();
    let prefix = format!("{label:<8}");
    let prefix_w = theme.display_width(&prefix);
    let caret_str = if read_only { "" } else { g.caret };
    let caret_w = theme.display_width(caret_str);
    let text_budget = inner_w.saturating_sub(prefix_w + caret_w);
    let raw = editor.text();
    let shown = tail_to_width(raw, text_budget, theme);
    let shown_w = theme.display_width(&shown);

    let mut runs = vec![
        StyledRun {
            text: prefix,
            style: theme.style(ThemeRole::Quiet),
        },
        StyledRun {
            text: shown,
            style: theme.style(ThemeRole::Text),
        },
    ];
    if !read_only {
        runs.push(StyledRun {
            text: caret_str.to_owned(),
            style: theme.bold(ThemeRole::Text),
        });
    }

    PanelRow::Runs {
        runs,
        hits: if read_only {
            Vec::new()
        } else {
            vec![PanelHitSpan {
                start_col: 0,
                width: inner_w,
                target: HitTarget::ModalEditorField,
            }]
        },
        row_target: None,
        caret_col: (!read_only).then_some(prefix_w + shown_w),
    }
}

/// Keeps the trailing portion of typed text within `max_width` so the caret always stays visible.
fn tail_to_width(text: &str, max_width: usize, theme: &Theme) -> String {
    if max_width == 0 || theme.display_width(text) <= max_width {
        return if max_width == 0 {
            String::new()
        } else {
            text.to_owned()
        };
    }
    let graphemes: Vec<&str> = text.graphemes(true).collect();
    let mut width = 0usize;
    let mut start = graphemes.len();
    for (idx, g) in graphemes.iter().enumerate().rev() {
        let gw = theme.display_width(g);
        if width + gw > max_width {
            break;
        }
        width += gw;
        start = idx;
    }
    graphemes[start..].concat()
}

#[allow(clippy::too_many_arguments)]
fn build_two_action_row(
    left_label: String,
    left_style: Style,
    left_target: Option<HitTarget>,
    right_label: String,
    right_style: Style,
    right_target: Option<HitTarget>,
    inner_w: usize,
    theme: &Theme,
) -> PanelRow {
    let lw = theme.display_width(&left_label);
    let rw = theme.display_width(&right_label);
    let gap = inner_w.saturating_sub(lw + rw).max(2);
    let mut hits = Vec::new();
    if let Some(lt) = left_target {
        hits.push(PanelHitSpan {
            start_col: 0,
            width: lw,
            target: lt,
        });
    }
    if let Some(rt) = right_target {
        hits.push(PanelHitSpan {
            start_col: lw + gap,
            width: rw,
            target: rt,
        });
    }
    PanelRow::Runs {
        runs: vec![
            StyledRun {
                text: left_label,
                style: left_style,
            },
            StyledRun {
                text: " ".repeat(gap),
                style: theme.style(ThemeRole::Text),
            },
            StyledRun {
                text: right_label,
                style: right_style,
            },
        ],
        hits,
        row_target: None,
        caret_col: None,
    }
}

fn push_wrapped_multiline(
    rows: &mut Vec<PanelRow>,
    text: &str,
    width: usize,
    indent: &str,
    style: Style,
    row_target: Option<&HitTarget>,
    theme: &Theme,
) {
    let indent_w = theme.display_width(indent);
    let avail = width.saturating_sub(indent_w).max(1);
    let cleaned = clean_multiline(text);
    for raw_line in cleaned.lines() {
        if raw_line.trim().is_empty() {
            rows.push(PanelRow::Blank);
            continue;
        }
        for seg in wrap_text_to_width(raw_line, avail, avail, theme) {
            rows.push(PanelRow::single_with_target(
                format!("{indent}{seg}"),
                style,
                row_target.cloned(),
            ));
        }
    }
}

fn push_prefixed_wrapped_panel_rows(
    rows: &mut Vec<PanelRow>,
    prefix: &str,
    cont_indent: &str,
    text: &str,
    inner_w: usize,
    style: Style,
    theme: &Theme,
) {
    let first_avail = inner_w.saturating_sub(theme.display_width(prefix)).max(1);
    let cont_avail = inner_w
        .saturating_sub(theme.display_width(cont_indent))
        .max(1);
    let cleaned = clean_single_line(text);
    for (idx, seg) in wrap_text_to_width(&cleaned, first_avail, cont_avail, theme)
        .into_iter()
        .enumerate()
    {
        let lead = if idx == 0 { prefix } else { cont_indent };
        rows.push(PanelRow::single(format!("{lead}{seg}"), style));
    }
}

fn push_phone_prefixed_wrapped_blocks(
    blocks: &mut Vec<PhoneSheetBlock>,
    prefix: &str,
    cont_indent: &str,
    text: &str,
    prose_w: usize,
    style: Style,
    theme: &Theme,
) {
    let first_avail = prose_w.saturating_sub(theme.display_width(prefix)).max(1);
    let cont_avail = prose_w
        .saturating_sub(theme.display_width(cont_indent))
        .max(1);
    let cleaned = clean_single_line(text);
    for (idx, seg) in wrap_text_to_width(&cleaned, first_avail, cont_avail, theme)
        .into_iter()
        .enumerate()
    {
        let lead = if idx == 0 { prefix } else { cont_indent };
        blocks.push(PhoneSheetBlock::single_prose(format!("{lead}{seg}"), style));
    }
}

/// Computes the page-aligned scroll offset whose rendered block slice contains `target_block`,
/// matching [`resolve_phone_detail_pages`] pagination boundaries.
fn phone_page_scroll_for_block(heights: &[usize], view_h: usize, target_block: usize) -> usize {
    if heights.is_empty() || view_h == 0 || target_block >= heights.len() {
        return 0;
    }
    let mut block_starts = Vec::with_capacity(heights.len());
    let mut total_h = 0usize;
    for &h in heights {
        block_starts.push(total_h);
        total_h += h;
    }
    if total_h <= view_h {
        return 0;
    }
    let mut b = 0usize;
    while b < heights.len() {
        let page_start_b = b;
        let mut used = heights[b];
        b += 1;
        while b < heights.len() && used + heights[b] <= view_h {
            used += heights[b];
            b += 1;
        }
        if target_block >= page_start_b && target_block < b {
            return block_starts[page_start_b];
        }
    }
    block_starts[target_block]
}

fn push_phone_wrapped_multiline(
    blocks: &mut Vec<PhoneSheetBlock>,
    text: &str,
    width: usize,
    style: Style,
    centered: bool,
    inset_one: bool,
    theme: &Theme,
) {
    let cleaned = clean_multiline(text);
    for raw_line in cleaned.lines() {
        if raw_line.trim().is_empty() {
            blocks.push(PhoneSheetBlock::Blank);
            continue;
        }
        for seg in wrap_text_to_width(raw_line, width.max(1), width.max(1), theme) {
            blocks.push(PhoneSheetBlock::Prose {
                runs: vec![StyledRun { text: seg, style }],
                inset_one,
                centered,
                caret_col: None,
                hit: None,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// 1. Calling-you-in Question modal (desktop 64x17 & phone 42x24 + reply sheet)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_desktop_question(
    buf: &mut Buffer,
    frame_area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    q: &QuestionModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let keymap = &snapshot.config.keymap;
    let inner_w =
        usize::from(DESKTOP_PANEL_WIDTH.min(frame_area.width.saturating_sub(2))).saturating_sub(4);

    let title = format!(
        "{}{} asks {} {}",
        theme.emoji_prefix(EMOJI_ASKS),
        q.provider.display_name(),
        g.mid_dot,
        q.pr_key.slug()
    );

    let back_key = format_primary_key(keymap, KeyAction::Back);
    let mut rows = Vec::new();

    if q.is_terminal_prompt_only() {
        let sentence = match q.terminal_prompt {
            Some(TerminalPrompt::Permission) => {
                format!("{} asks for permission", q.provider.display_name())
            }
            Some(TerminalPrompt::SignIn) => {
                format!("{} needs sign-in", q.provider.display_name())
            }
            None if q.can_attach => format!(
                "{} stopped. Open agent to resume.",
                q.provider.display_name()
            ),
            None => q.recovery_workflow.map_or_else(
                || format!("{} stopped.", q.provider.display_name()),
                |wf| {
                    format!(
                        "{} stopped. Start {} again to continue.",
                        q.provider.display_name(),
                        wf.display_name()
                    )
                },
            ),
        };
        push_wrapped_multiline(
            &mut rows,
            &sentence,
            inner_w,
            "",
            theme.bold(ThemeRole::Text),
            None,
            theme,
        );
        rows.push(PanelRow::Blank);
        let close_btn = format!("[ {back_key} Close ]");
        if q.can_attach {
            let agent_key = format_primary_key(keymap, KeyAction::Agent);
            let open_btn = format!("[ {agent_key} Open agent ]");
            rows.push(build_two_action_row(
                open_btn,
                theme.bold(ThemeRole::Agent),
                Some(HitTarget::ModalOpenAgent {
                    session_id: q.session_id.clone(),
                    pr_key: q.pr_key.clone(),
                }),
                close_btn,
                theme.underlined(ThemeRole::Text),
                Some(HitTarget::ModalBack),
                inner_w,
                theme,
            ));
        } else {
            let close_w = theme.display_width(&close_btn);
            rows.push(PanelRow::Runs {
                runs: vec![StyledRun {
                    text: close_btn,
                    style: theme.underlined(ThemeRole::Text),
                }],
                hits: vec![PanelHitSpan {
                    start_col: 0,
                    width: close_w,
                    target: HitTarget::ModalBack,
                }],
                row_target: None,
                caret_col: None,
            });
        }
        return render_desktop_panel(
            buf,
            frame_area,
            &title,
            ThemeRole::Agent,
            true,
            &rows,
            modal.scroll,
            None,
            None,
            theme,
            hit_map,
        );
    }

    let editing = q.editor.is_some();
    let frozen = q.is_frozen();
    let in_flight = q.question.as_ref().is_some_and(|rec| {
        overlay.in_flight.is_some_and(|t| {
            t.is_key_in_flight(&InFlightActionKey::AnswerQuestion {
                question_id: rec.id.clone(),
                revision: rec.revision,
            })
        })
    });
    let choices_enabled = !editing && !frozen && !in_flight;

    if let Some(rec) = &q.question {
        push_wrapped_multiline(
            &mut rows,
            &clean_single_line(&rec.prompt),
            inner_w,
            "",
            theme.bold(ThemeRole::Text),
            None,
            theme,
        );
        if let Some(context) = &rec.context
            && !context.trim().is_empty()
        {
            rows.push(PanelRow::Blank);
            push_wrapped_multiline(
                &mut rows,
                context,
                inner_w,
                "",
                theme.style(ThemeRole::Text),
                None,
                theme,
            );
        }

        if !rec.options.is_empty() {
            rows.push(PanelRow::Blank);
            for (idx, opt) in rec.options.iter().take(4).enumerate() {
                let opt_key = format_option_key(keymap, idx);
                let rec_tag = if opt.recommended {
                    " (recommended)"
                } else {
                    ""
                };
                let label_line = format!("{opt_key}  {}{rec_tag}", clean_single_line(&opt.label));
                let target = choices_enabled.then_some(HitTarget::ModalOption { index: idx });
                let style = if choices_enabled {
                    theme.style(ThemeRole::Text)
                } else {
                    theme.style(ThemeRole::Quiet)
                };
                push_wrapped_multiline(
                    &mut rows,
                    &label_line,
                    inner_w,
                    "",
                    style,
                    target.as_ref(),
                    theme,
                );
                if let Some(expl) = &opt.explanation
                    && !expl.trim().is_empty()
                {
                    push_wrapped_multiline(
                        &mut rows,
                        expl,
                        inner_w,
                        "   ",
                        theme.style(ThemeRole::Quiet),
                        target.as_ref(),
                        theme,
                    );
                }
            }
        }

        rows.push(PanelRow::Rule);

        if let Some(reason) = &q.frozen_reason {
            rows.push(PanelRow::single(
                clean_single_line(reason),
                theme.bold(ThemeRole::Bad),
            ));
            if let Some(ed) = &q.editor {
                rows.push(build_editor_row("Reply", ed, inner_w, true, theme));
            }
            rows.push(PanelRow::Blank);
            let close_lbl = format!("[ {back_key} Close ]");
            let cw = theme.display_width(&close_lbl);
            rows.push(PanelRow::Runs {
                runs: vec![StyledRun {
                    text: close_lbl,
                    style: theme.underlined(ThemeRole::Text),
                }],
                hits: vec![PanelHitSpan {
                    start_col: 0,
                    width: cw,
                    target: HitTarget::ModalBack,
                }],
                row_target: None,
                caret_col: None,
            });
        } else {
            let reply_key = format_primary_key(keymap, KeyAction::Reply);
            let del_key = format_primary_key(keymap, KeyAction::Delegate);
            let hint_style = if choices_enabled {
                theme.style(ThemeRole::Text)
            } else {
                theme.style(ThemeRole::Quiet)
            };
            rows.push(build_two_action_row(
                format!("{reply_key} Write reply"),
                hint_style,
                choices_enabled.then_some(HitTarget::ModalReply),
                format!("{del_key} Let {} decide", q.provider.display_name()),
                hint_style,
                choices_enabled.then_some(HitTarget::ModalDelegate),
                inner_w,
                theme,
            ));

            if let Some(ed) = &q.editor {
                rows.push(build_editor_row("Reply", ed, inner_w, false, theme));
                let send_key = format_primary_key(keymap, KeyAction::Send);
                let can_send = !ed.is_empty() && !in_flight;
                rows.push(build_two_action_row(
                    format!("{send_key} Send"),
                    if can_send {
                        theme.bold(ThemeRole::Good)
                    } else {
                        theme.style(ThemeRole::Quiet)
                    },
                    can_send.then_some(HitTarget::ModalSend),
                    format!("{back_key} Back"),
                    theme.style(ThemeRole::Text),
                    Some(HitTarget::ModalBack),
                    inner_w,
                    theme,
                ));
            } else {
                let back_lbl = format!("{back_key} Back");
                let bw = theme.display_width(&back_lbl);
                rows.push(PanelRow::Runs {
                    runs: vec![StyledRun {
                        text: back_lbl,
                        style: theme.style(ThemeRole::Quiet),
                    }],
                    hits: vec![PanelHitSpan {
                        start_col: 0,
                        width: bw,
                        target: HitTarget::ModalBack,
                    }],
                    row_target: None,
                    caret_col: None,
                });
            }
        }

        if let Some(work) = &rec.independent_work
            && !work.trim().is_empty()
        {
            rows.push(PanelRow::Rule);
            push_wrapped_multiline(
                &mut rows,
                &clean_single_line(work),
                inner_w,
                "",
                theme.style(ThemeRole::Quiet),
                None,
                theme,
            );
        }
    }

    render_desktop_panel(
        buf,
        frame_area,
        &title,
        ThemeRole::Agent,
        true,
        &rows,
        modal.scroll,
        None,
        None,
        theme,
        hit_map,
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_phone_question(
    buf: &mut Buffer,
    area: Rect,
    _snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    q: &QuestionModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let prose_w = usize::from(area.width.saturating_sub(4));
    let slug = q.pr_key.slug();

    // Dedicated phone Custom reply sheet keeping Question open behind it!
    if let Some(ed) = &q.editor {
        let mut blocks = Vec::new();
        if let Some(rec) = &q.question {
            push_phone_wrapped_multiline(
                &mut blocks,
                &clean_single_line(&rec.prompt),
                prose_w,
                theme.bold(ThemeRole::Text),
                false,
                false,
                theme,
            );
        }
        blocks.push(PhoneSheetBlock::Blank);
        blocks.push(PhoneSheetBlock::single_prose(
            "Your reply".to_owned(),
            theme.style(ThemeRole::Quiet),
        ));
        blocks.push(PhoneSheetBlock::Rule);

        let frozen = q.is_frozen();
        let caret = if frozen { "" } else { g.caret };
        let draft_line = format!(
            "{}{caret}",
            tail_to_width(ed.text(), prose_w.saturating_sub(1), theme)
        );
        let caret_col =
            (!frozen).then(|| theme.display_width(draft_line.trim_end_matches(g.caret)));
        blocks.push(PhoneSheetBlock::Prose {
            runs: vec![StyledRun {
                text: draft_line,
                style: theme.style(ThemeRole::Text),
            }],
            inset_one: false,
            centered: false,
            caret_col,
            hit: (!frozen).then_some(HitTarget::ModalEditorField),
        });

        if let Some(reason) = &q.frozen_reason {
            blocks.push(PhoneSheetBlock::Blank);
            push_phone_wrapped_multiline(
                &mut blocks,
                &clean_single_line(reason),
                prose_w,
                theme.bold(ThemeRole::Bad),
                false,
                false,
                theme,
            );
        }
        if let Some(work) = q
            .question
            .as_ref()
            .and_then(|r| r.independent_work.as_deref())
            && !work.trim().is_empty()
        {
            blocks.push(PhoneSheetBlock::Rule);
            push_phone_wrapped_multiline(
                &mut blocks,
                &clean_single_line(work),
                prose_w,
                theme.style(ThemeRole::Quiet),
                false,
                false,
                theme,
            );
        }

        let in_flight = q.question.as_ref().is_some_and(|rec| {
            overlay.in_flight.is_some_and(|t| {
                t.is_key_in_flight(&InFlightActionKey::AnswerQuestion {
                    question_id: rec.id.clone(),
                    revision: rec.revision,
                })
            })
        });
        let can_send = !frozen && !ed.is_empty() && !in_flight;
        let mut bottom = Vec::new();
        if !frozen {
            bottom.push(PhoneSheetBlock::Button {
                label: "Send".to_owned(),
                role: if can_send {
                    ThemeRole::Good
                } else {
                    ThemeRole::Quiet
                },
                bold: can_send,
                target: can_send.then_some(HitTarget::ModalSend),
            });
        }
        bottom.push(PhoneSheetBlock::Button {
            label: if frozen { "Close" } else { "Cancel" }.to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::ModalBack),
        });

        return render_phone_sheet(
            buf,
            area,
            "Write reply",
            ThemeRole::Text,
            Some(&slug),
            &blocks,
            &bottom,
            modal.scroll,
            None,
            overlay.feedback_message,
            theme,
            hit_map,
        );
    }

    let title = format!(
        "{}{} asks",
        theme.emoji_prefix(EMOJI_ASKS),
        q.provider.display_name()
    );
    let mut blocks = Vec::new();

    if q.is_terminal_prompt_only() {
        let sentence = match q.terminal_prompt {
            Some(TerminalPrompt::Permission) => {
                format!("{} asks for permission", q.provider.display_name())
            }
            Some(TerminalPrompt::SignIn) => format!("{} needs sign-in", q.provider.display_name()),
            None if q.can_attach => format!(
                "{} stopped. Open agent to resume.",
                q.provider.display_name()
            ),
            None => q.recovery_workflow.map_or_else(
                || format!("{} stopped.", q.provider.display_name()),
                |wf| {
                    format!(
                        "{} stopped. Start {} again to continue.",
                        q.provider.display_name(),
                        wf.display_name()
                    )
                },
            ),
        };
        push_phone_wrapped_multiline(
            &mut blocks,
            &sentence,
            prose_w,
            theme.bold(ThemeRole::Text),
            false,
            false,
            theme,
        );
        let mut bottom = Vec::new();
        if q.can_attach {
            bottom.push(PhoneSheetBlock::Button {
                label: "Open agent".to_owned(),
                role: ThemeRole::Agent,
                bold: true,
                target: Some(HitTarget::ModalOpenAgent {
                    session_id: q.session_id.clone(),
                    pr_key: q.pr_key.clone(),
                }),
            });
        }
        bottom.push(PhoneSheetBlock::Button {
            label: "Close".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::ModalBack),
        });
        return render_phone_sheet(
            buf,
            area,
            &title,
            ThemeRole::Agent,
            Some(&slug),
            &blocks,
            &bottom,
            modal.scroll,
            None,
            overlay.feedback_message,
            theme,
            hit_map,
        );
    }

    let frozen = q.is_frozen();
    let in_flight = q.question.as_ref().is_some_and(|rec| {
        overlay.in_flight.is_some_and(|t| {
            t.is_key_in_flight(&InFlightActionKey::AnswerQuestion {
                question_id: rec.id.clone(),
                revision: rec.revision,
            })
        })
    });
    let active = !frozen && !in_flight;

    if let Some(rec) = &q.question {
        push_phone_wrapped_multiline(
            &mut blocks,
            &clean_single_line(&rec.prompt),
            prose_w,
            theme.bold(ThemeRole::Text),
            false,
            false,
            theme,
        );
        if let Some(context) = &rec.context
            && !context.trim().is_empty()
        {
            blocks.push(PhoneSheetBlock::Blank);
            push_phone_wrapped_multiline(
                &mut blocks,
                context,
                prose_w,
                theme.style(ThemeRole::Text),
                false,
                false,
                theme,
            );
        }
        blocks.push(PhoneSheetBlock::Blank);

        if let Some(reason) = &q.frozen_reason {
            push_phone_wrapped_multiline(
                &mut blocks,
                &clean_single_line(reason),
                prose_w,
                theme.bold(ThemeRole::Bad),
                false,
                false,
                theme,
            );
            blocks.push(PhoneSheetBlock::Button {
                label: "Close".to_owned(),
                role: ThemeRole::Text,
                bold: false,
                target: Some(HitTarget::ModalBack),
            });
        } else {
            let btn_inner = usize::from(area.width).saturating_sub(4);
            for (idx, opt) in rec.options.iter().take(4).enumerate() {
                let rec_tag = if opt.recommended {
                    " (recommended)"
                } else {
                    ""
                };
                let full_label = format!("{}{rec_tag}", clean_single_line(&opt.label));
                let fits_in_btn = theme.display_width(&full_label) <= btn_inner;
                let btn_label = if fits_in_btn {
                    full_label.clone()
                } else {
                    format!("Option {}{rec_tag}", idx + 1)
                };
                blocks.push(PhoneSheetBlock::Button {
                    label: btn_label,
                    role: if active {
                        ThemeRole::Text
                    } else {
                        ThemeRole::Quiet
                    },
                    bold: opt.recommended && active,
                    target: active.then_some(HitTarget::ModalOption { index: idx }),
                });
                if !fits_in_btn {
                    push_phone_wrapped_multiline(
                        &mut blocks,
                        &full_label,
                        prose_w,
                        theme.style(ThemeRole::Text),
                        true,
                        false,
                        theme,
                    );
                }
                if let Some(expl) = &opt.explanation
                    && !expl.trim().is_empty()
                {
                    push_phone_wrapped_multiline(
                        &mut blocks,
                        expl,
                        prose_w,
                        theme.style(ThemeRole::Quiet),
                        true,
                        false,
                        theme,
                    );
                }
            }
            blocks.push(PhoneSheetBlock::Button {
                label: "Write reply".to_owned(),
                role: ThemeRole::Text,
                bold: false,
                target: active.then_some(HitTarget::ModalReply),
            });
            blocks.push(PhoneSheetBlock::Button {
                label: format!("Let {} decide", q.provider.display_name()),
                role: ThemeRole::Text,
                bold: false,
                target: active.then_some(HitTarget::ModalDelegate),
            });
        }

        if let Some(work) = &rec.independent_work
            && !work.trim().is_empty()
        {
            push_phone_wrapped_multiline(
                &mut blocks,
                &clean_single_line(work),
                prose_w,
                theme.style(ThemeRole::Quiet),
                false,
                false,
                theme,
            );
        }
    }

    render_phone_sheet(
        buf,
        area,
        &title,
        ThemeRole::Agent,
        Some(&slug),
        &blocks,
        &[],
        modal.scroll,
        None,
        overlay.feedback_message,
        theme,
        hit_map,
    )
}

fn format_option_key(keymap: &Keymap, idx: usize) -> String {
    let action = match idx {
        0 => KeyAction::Option1,
        1 => KeyAction::Option2,
        2 => KeyAction::Option3,
        _ => KeyAction::Option4,
    };
    format_primary_key(keymap, action)
}

// ---------------------------------------------------------------------------
// 2. Commit-pinned Go-ahead confirmation (desktop 64x12..15 & phone 42x24 / 38x16)
// ---------------------------------------------------------------------------

const fn hold_dialog_title(action_kind: HoldActionKind, frozen: bool) -> &'static str {
    match (action_kind, frozen) {
        (HoldActionKind::Merge, false) => "Confirm merge",
        (HoldActionKind::Approve, false) => "Confirm approval",
        (HoldActionKind::ApproveAndMerge, false) => "Confirm approval and merge",
        (HoldActionKind::Merge, true) => "Merge blocked",
        (HoldActionKind::Approve, true) => "Approval blocked",
        (HoldActionKind::ApproveAndMerge, true) => "Approval and merge blocked",
    }
}

fn hold_action_description(ga: &GoAheadModalState) -> String {
    match ga.hold.action_kind {
        HoldActionKind::Merge => ga.hold.merge_plan.as_ref().map_or_else(
            || "Merge pull request".to_owned(),
            |p| clean_single_line(&p.method.describe(&p.base_branch)),
        ),
        HoldActionKind::Approve => "Approve as you".to_owned(),
        HoldActionKind::ApproveAndMerge => ga.hold.merge_plan.as_ref().map_or_else(
            || "Approve as you and merge".to_owned(),
            |p| {
                let merge_desc = clean_single_line(&p.method.describe(&p.base_branch));
                let lower = lowercase_first(&merge_desc);
                format!("Approve as you and {lower}")
            },
        ),
    }
}

fn lowercase_first(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(s.len());
    for c in first.to_lowercase() {
        out.push(c);
    }
    out.push_str(chars.as_str());
    out
}

fn hold_checks_and_reviews(
    ga: &GoAheadModalState,
    theme: &Theme,
) -> ((String, ThemeRole), (String, ThemeRole)) {
    let g = theme.glyphs();
    ga.hold.readiness_evidence.as_ref().map_or_else(
        || {
            (
                (
                    format!("{} Checks pending verification", g.pending),
                    ThemeRole::Quiet,
                ),
                (
                    format!("{} Reviews pending verification", g.pending),
                    ThemeRole::Quiet,
                ),
            )
        },
        |ev| {
            let checks = if ev.checks_passing {
                (
                    format!("{} {}", g.pass, clean_single_line(&ev.checks_summary)),
                    ThemeRole::Good,
                )
            } else if ev.checks_pending {
                (
                    format!("{} {}", g.pending, clean_single_line(&ev.checks_summary)),
                    ThemeRole::Quiet,
                )
            } else {
                (
                    format!("{} {}", g.fail, clean_single_line(&ev.checks_summary)),
                    ThemeRole::Bad,
                )
            };
            let open_suffix = match ev.unresolved_points {
                0 => String::new(),
                1 => format!(" {} 1 open thread", g.mid_dot),
                n => format!(" {} {n} open threads", g.mid_dot),
            };
            let reviews = if ev.approvers.is_empty() {
                (format!("No approvals yet{open_suffix}"), ThemeRole::Quiet)
            } else {
                let names: Vec<String> = ev
                    .approvers
                    .iter()
                    .map(|a| clean_single_line(a))
                    .filter(|a| !a.is_empty())
                    .collect();
                (
                    format!("{} Approved by {}{open_suffix}", g.pass, names.join(", ")),
                    ThemeRole::Good,
                )
            };
            (checks, reviews)
        },
    )
}

fn hold_impact_text(ga: &GoAheadModalState) -> String {
    if let Some(impact) = &ga.hold.impact {
        let clean = clean_single_line(impact);
        if !clean.is_empty() {
            return clean;
        }
    }
    match ga.hold.action_kind {
        HoldActionKind::Approve => "Posts your review without merging".to_owned(),
        HoldActionKind::Merge | HoldActionKind::ApproveAndMerge => ga
            .hold
            .merge_plan
            .as_ref()
            .and_then(|p| p.summary.as_deref())
            .map(clean_single_line)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Merges the pinned commit".to_owned()),
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_desktop_go_ahead(
    buf: &mut Buffer,
    frame_area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    ga: &GoAheadModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let keymap = &snapshot.config.keymap;
    let inner_w =
        usize::from(DESKTOP_PANEL_WIDTH.min(frame_area.width.saturating_sub(2))).saturating_sub(4);

    let title_prefix = hold_dialog_title(ga.hold.action_kind, ga.frozen.is_some());
    let title = format!("{title_prefix} {} {}", g.mid_dot, ga.pr_key.slug());
    let title_role = if ga.frozen.is_some() {
        ThemeRole::Bad
    } else {
        ThemeRole::Text
    };

    let mut rows = Vec::new();
    let push_kv = |rows: &mut Vec<PanelRow>, label: &str, value: &str, val_style: Style| {
        let prefix = format!("{label:<10}");
        let val_w = inner_w.saturating_sub(10).max(1);
        for (i, seg) in wrap_text_to_width(value, val_w, val_w, theme)
            .into_iter()
            .enumerate()
        {
            if i == 0 {
                rows.push(PanelRow::Runs {
                    runs: vec![
                        StyledRun {
                            text: prefix.clone(),
                            style: theme.style(ThemeRole::Quiet),
                        },
                        StyledRun {
                            text: seg,
                            style: val_style,
                        },
                    ],
                    hits: Vec::new(),
                    row_target: None,
                    caret_col: None,
                });
            } else {
                rows.push(PanelRow::single(format!("          {seg}"), val_style));
            }
        }
    };

    push_kv(
        &mut rows,
        "Agent",
        ga.provider.display_name(),
        theme.style(ThemeRole::Agent),
    );
    push_kv(
        &mut rows,
        "Action",
        &hold_action_description(ga),
        theme.style(ThemeRole::Text),
    );
    // Full 40-char Commit SHA (NEVER ellipsized!).
    push_kv(
        &mut rows,
        "Commit",
        &clean_single_line(&ga.hold.head_sha),
        theme.bold(ThemeRole::Text),
    );

    let ((checks_txt, checks_role), (reviews_txt, reviews_role)) =
        hold_checks_and_reviews(ga, theme);
    push_kv(&mut rows, "Checks", &checks_txt, theme.style(checks_role));
    push_kv(
        &mut rows,
        "Reviews",
        &reviews_txt,
        theme.style(reviews_role),
    );
    push_kv(
        &mut rows,
        "Impact",
        &hold_impact_text(ga),
        theme.style(ThemeRole::Text),
    );

    // Distinct Review to post (for Approve and ApproveAndMerge — NEVER ellipsized!).
    if matches!(
        ga.hold.action_kind,
        HoldActionKind::Approve | HoldActionKind::ApproveAndMerge
    ) && !ga.hold.review_lines.is_empty()
    {
        rows.push(PanelRow::Rule);
        rows.push(PanelRow::single(
            "Review to post".to_owned(),
            theme.style(ThemeRole::Quiet),
        ));
        for line in &ga.hold.review_lines {
            push_wrapped_multiline(
                &mut rows,
                line,
                inner_w,
                "",
                theme.style(ThemeRole::Text),
                None,
                theme,
            );
        }
    }

    // Optional detailed merge summary lines (kept distinct from review_lines, NEVER ellipsized!).
    if matches!(
        ga.hold.action_kind,
        HoldActionKind::Merge | HoldActionKind::ApproveAndMerge
    ) && let Some(summary) = ga
        .hold
        .merge_plan
        .as_ref()
        .and_then(|p| p.summary.as_deref())
    {
        let clean_sum = clean_multiline(summary);
        let impact_str = hold_impact_text(ga);
        let action_str = hold_action_description(ga);
        if !clean_sum.trim().is_empty()
            && clean_sum.trim() != impact_str
            && clean_sum.trim() != action_str
        {
            rows.push(PanelRow::Rule);
            rows.push(PanelRow::single(
                "Merge plan".to_owned(),
                theme.style(ThemeRole::Quiet),
            ));
            push_wrapped_multiline(
                &mut rows,
                &clean_sum,
                inner_w,
                "",
                theme.style(ThemeRole::Text),
                None,
                theme,
            );
        }
    }

    rows.push(PanelRow::Rule);
    let back_key = format_primary_key(keymap, KeyAction::Back);

    if let Some(frozen) = &ga.frozen {
        rows.push(PanelRow::single(
            clean_single_line(&frozen.sentence),
            theme.bold(ThemeRole::Bad),
        ));
        if let Some(latest) = &frozen.latest_sha {
            push_kv(
                &mut rows,
                "Latest",
                &clean_single_line(latest),
                theme.bold(ThemeRole::Text),
            );
            rows.push(PanelRow::single(
                "Evidence above applies only to the old commit.".to_owned(),
                theme.style(ThemeRole::Quiet),
            ));
        }
        rows.push(PanelRow::Blank);
        let close_lbl = format!("[ {back_key} Close ]");
        let cw = theme.display_width(&close_lbl);
        rows.push(PanelRow::Runs {
            runs: vec![StyledRun {
                text: close_lbl,
                style: theme.underlined(ThemeRole::Text),
            }],
            hits: vec![PanelHitSpan {
                start_col: 0,
                width: cw,
                target: HitTarget::ModalBack,
            }],
            row_target: None,
            caret_col: None,
        });
    } else {
        rows.push(PanelRow::single(
            format!(
                "Only {} will act on this commit.",
                ga.provider.display_name()
            ),
            theme.style(ThemeRole::Text),
        ));

        if !ga.verification.can_confirm() {
            let notice = hold_verification_notice(&ga.verification);
            push_wrapped_multiline(
                &mut rows,
                notice,
                inner_w,
                "",
                theme.style(ThemeRole::Bad),
                None,
                theme,
            );
        }

        rows.push(PanelRow::Blank);
        let confirm_key = format_primary_key(keymap, KeyAction::Confirm);
        let in_flight = overlay.in_flight.is_some_and(|t| {
            t.is_key_in_flight(&InFlightActionKey::DecideHold {
                hold_id: ga.hold.id.clone(),
                revision: ga.hold.revision,
            })
        });
        let panel_rect = compute_desktop_panel_rect(frame_area, rows.len().saturating_add(1), None);
        let view_h = usize::from(panel_rect.height.saturating_sub(2));
        // Determine whether the end of this verified plan is visible on this render!
        let will_see_end = modal.scroll.saturating_add(view_h) > rows.len();
        let can_confirm = (ga.seen_end || will_see_end)
            && ga.verification.can_confirm()
            && !in_flight
            && ga
                .hold
                .validate_for_go(
                    &ga.hold.id,
                    ga.hold.revision,
                    &ga.hold.session_id,
                    &ga.hold.head_sha,
                )
                .is_ok();

        let confirm_lbl = format!("[ {confirm_key} Confirm go ahead ]");
        let cancel_lbl = format!("[ {back_key} Cancel ]");
        let cancel_style = if ga.cancel_underlined {
            theme.underlined(ThemeRole::Text)
        } else {
            theme.style(ThemeRole::Text)
        };
        rows.push(build_two_action_row(
            confirm_lbl,
            if can_confirm {
                theme.bold(ThemeRole::Good)
            } else {
                theme.style(ThemeRole::Quiet)
            },
            can_confirm.then(|| HitTarget::ModalConfirmGoAhead {
                hold_id: ga.hold.id.clone(),
                revision: ga.hold.revision,
                session_id: ga.hold.session_id.clone(),
                pr_key: ga.pr_key.clone(),
                head_sha: ga.hold.head_sha.clone(),
            }),
            cancel_lbl,
            cancel_style,
            Some(HitTarget::ModalBack),
            inner_w,
            theme,
        ));
    }

    render_desktop_panel(
        buf,
        frame_area,
        &title,
        title_role,
        false,
        &rows,
        modal.scroll,
        None,
        None,
        theme,
        hit_map,
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_phone_go_ahead(
    buf: &mut Buffer,
    area: Rect,
    _snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    ga: &GoAheadModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let prose_w = usize::from(area.width.saturating_sub(4));
    // Full 40-char hash uses 1-cell inset per edge (`docs/design.md#layout-geometry`):
    // At 42 columns inner width is 40 (exact 1 line!), at 38 columns inner width is 36 (wraps cleanly!).
    let sha_w = usize::from(area.width.saturating_sub(2)).max(1);
    let slug = ga.pr_key.slug();
    let title = hold_dialog_title(ga.hold.action_kind, ga.frozen.is_some());
    let title_role = if ga.frozen.is_some() {
        ThemeRole::Bad
    } else {
        ThemeRole::Text
    };

    let mut blocks = Vec::new();
    let head_line = format!(
        "{} {} {}",
        ga.provider.display_name(),
        g.mid_dot,
        hold_action_description(ga)
    );
    push_phone_wrapped_multiline(
        &mut blocks,
        &head_line,
        prose_w,
        theme.style(ThemeRole::Text),
        false,
        false,
        theme,
    );
    push_phone_wrapped_multiline(
        &mut blocks,
        &hold_impact_text(ga),
        prose_w,
        theme.style(ThemeRole::Quiet),
        false,
        false,
        theme,
    );
    blocks.push(PhoneSheetBlock::Blank);

    blocks.push(PhoneSheetBlock::single_prose(
        "Commit".to_owned(),
        theme.style(ThemeRole::Quiet),
    ));
    push_phone_wrapped_multiline(
        &mut blocks,
        &clean_single_line(&ga.hold.head_sha),
        sha_w,
        theme.bold(ThemeRole::Text),
        false,
        true,
        theme,
    );
    blocks.push(PhoneSheetBlock::Blank);

    let ((checks_txt, checks_role), (reviews_txt, reviews_role)) =
        hold_checks_and_reviews(ga, theme);
    push_phone_wrapped_multiline(
        &mut blocks,
        &checks_txt,
        prose_w,
        theme.style(checks_role),
        false,
        false,
        theme,
    );
    push_phone_wrapped_multiline(
        &mut blocks,
        &reviews_txt,
        prose_w,
        theme.style(reviews_role),
        false,
        false,
        theme,
    );

    if matches!(
        ga.hold.action_kind,
        HoldActionKind::Approve | HoldActionKind::ApproveAndMerge
    ) && !ga.hold.review_lines.is_empty()
    {
        blocks.push(PhoneSheetBlock::Blank);
        blocks.push(PhoneSheetBlock::single_prose(
            "Review to post".to_owned(),
            theme.style(ThemeRole::Quiet),
        ));
        for line in &ga.hold.review_lines {
            push_phone_wrapped_multiline(
                &mut blocks,
                line,
                prose_w,
                theme.style(ThemeRole::Text),
                false,
                false,
                theme,
            );
        }
    }

    if matches!(
        ga.hold.action_kind,
        HoldActionKind::Merge | HoldActionKind::ApproveAndMerge
    ) && let Some(summary) = ga
        .hold
        .merge_plan
        .as_ref()
        .and_then(|p| p.summary.as_deref())
    {
        let clean_sum = clean_multiline(summary);
        let impact_str = hold_impact_text(ga);
        let action_str = hold_action_description(ga);
        if !clean_sum.trim().is_empty()
            && clean_sum.trim() != impact_str
            && clean_sum.trim() != action_str
        {
            blocks.push(PhoneSheetBlock::Blank);
            blocks.push(PhoneSheetBlock::single_prose(
                "Merge plan".to_owned(),
                theme.style(ThemeRole::Quiet),
            ));
            push_phone_wrapped_multiline(
                &mut blocks,
                &clean_sum,
                prose_w,
                theme.style(ThemeRole::Text),
                false,
                false,
                theme,
            );
        }
    }

    blocks.push(PhoneSheetBlock::Blank);
    let mut bottom = Vec::new();
    let view_h = usize::from(area.height.saturating_sub(3));

    if let Some(frozen) = &ga.frozen {
        push_phone_wrapped_multiline(
            &mut blocks,
            &clean_single_line(&frozen.sentence),
            prose_w,
            theme.bold(ThemeRole::Bad),
            false,
            false,
            theme,
        );
        if let Some(latest) = &frozen.latest_sha {
            blocks.push(PhoneSheetBlock::single_prose(
                "Latest".to_owned(),
                theme.style(ThemeRole::Quiet),
            ));
            push_phone_wrapped_multiline(
                &mut blocks,
                &clean_single_line(latest),
                sha_w,
                theme.bold(ThemeRole::Text),
                false,
                true,
                theme,
            );
            push_phone_wrapped_multiline(
                &mut blocks,
                "Evidence above applies only to the old commit.",
                prose_w,
                theme.style(ThemeRole::Quiet),
                false,
                false,
                theme,
            );
        }
        let body_h: usize = blocks.iter().map(PhoneSheetBlock::height).sum();
        if body_h + 3 > view_h {
            // Overflowing phone sheets replace the right header PR slug with paging controls, so
            // prepend PR identity at the top of the scrollable plan body.
            let mut id_blocks = Vec::new();
            push_phone_wrapped_multiline(
                &mut id_blocks,
                &slug,
                prose_w,
                theme.bold(ThemeRole::Text),
                false,
                false,
                theme,
            );
            blocks.splice(0..0, id_blocks);
        }
        bottom.push(PhoneSheetBlock::Button {
            label: "Close".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::ModalBack),
        });
    } else {
        push_phone_wrapped_multiline(
            &mut blocks,
            &format!(
                "Only {} will act on this commit.",
                ga.provider.display_name()
            ),
            prose_w,
            theme.style(ThemeRole::Text),
            false,
            false,
            theme,
        );
        if !ga.verification.can_confirm() {
            push_phone_wrapped_multiline(
                &mut blocks,
                hold_verification_notice(&ga.verification),
                prose_w,
                theme.style(ThemeRole::Bad),
                false,
                false,
                theme,
            );
        }

        let body_h_before: usize = blocks.iter().map(PhoneSheetBlock::height).sum();
        if body_h_before + 6 > view_h {
            // Overflowing phone sheets replace the right header PR slug with paging controls, so
            // prepend PR identity at the top of the scrollable plan body.
            let mut id_blocks = Vec::new();
            push_phone_wrapped_multiline(
                &mut id_blocks,
                &slug,
                prose_w,
                theme.bold(ThemeRole::Text),
                false,
                false,
                theme,
            );
            blocks.splice(0..0, id_blocks);
        }

        let in_flight = overlay.in_flight.is_some_and(|t| {
            t.is_key_in_flight(&InFlightActionKey::DecideHold {
                hold_id: ga.hold.id.clone(),
                revision: ga.hold.revision,
            })
        });
        let body_h: usize = blocks.iter().map(PhoneSheetBlock::height).sum();
        let reached_now = if body_h + 6 <= view_h {
            true
        } else {
            let mut heights: Vec<usize> = blocks.iter().map(PhoneSheetBlock::height).collect();
            heights.push(3);
            heights.push(3);
            let plan = resolve_phone_detail_pages(&heights, view_h, modal.scroll);
            plan.end_block >= heights.len()
        };
        let can_confirm = (ga.seen_end || reached_now)
            && ga.verification.can_confirm()
            && !in_flight
            && ga
                .hold
                .validate_for_go(
                    &ga.hold.id,
                    ga.hold.revision,
                    &ga.hold.session_id,
                    &ga.hold.head_sha,
                )
                .is_ok();

        bottom.push(PhoneSheetBlock::Button {
            label: "Confirm go ahead".to_owned(),
            role: if can_confirm {
                ThemeRole::Good
            } else {
                ThemeRole::Quiet
            },
            bold: can_confirm,
            target: can_confirm.then(|| HitTarget::ModalConfirmGoAhead {
                hold_id: ga.hold.id.clone(),
                revision: ga.hold.revision,
                session_id: ga.hold.session_id.clone(),
                pr_key: ga.pr_key.clone(),
                head_sha: ga.hold.head_sha.clone(),
            }),
        });
        bottom.push(PhoneSheetBlock::Button {
            label: "Cancel".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::ModalBack),
        });
    }

    render_phone_sheet(
        buf,
        area,
        title,
        title_role,
        Some(&slug),
        &blocks,
        &bottom,
        modal.scroll,
        None,
        overlay.feedback_message,
        theme,
        hit_map,
    )
}

// ---------------------------------------------------------------------------
// 2b. Commit-pinned direct Merge confirmation (desktop 64 cols & phone sheet)
// ---------------------------------------------------------------------------

/// Resolves the dynamic keyboard shortcut for the workflow fallback (`Start Defend` or
/// `Start Attack`) inside the `DirectMerge` modal from `[keys].start`, suppressing it when it would
/// collide with any `GoAhead` binding or merge-method digit selector (`Option1`..`Option3`).
pub(crate) fn direct_merge_fallback_key(
    keymap: &Keymap,
    workflow: WorkflowKind,
) -> Option<KeyCode> {
    let keys = keymap.keys_for(KeyAction::Start);
    let candidate = match workflow {
        WorkflowKind::Attack => keys.first().copied()?,
        WorkflowKind::Defend => keys.get(1).or_else(|| keys.first()).copied()?,
        WorkflowKind::Fleche => return None,
    };
    if keymap
        .action_for(FocusContext::GoAhead, candidate)
        .is_some()
        || matches!(
            keymap.action_for(FocusContext::Picker, candidate),
            Some(KeyAction::Option1 | KeyAction::Option2 | KeyAction::Option3)
        )
    {
        return None;
    }
    Some(candidate)
}

/// Returns the eligible fallback workflow (`Defend` for author PRs, `Attack` for maintainer-landed
/// reviewer PRs) when no active session owns `pr_key`.
pub(crate) fn direct_merge_fallback_workflow(
    snapshot: &DashboardSnapshot,
    pr_key: &PrKey,
) -> Option<WorkflowKind> {
    if !snapshot
        .pr_details
        .get(pr_key)
        .is_some_and(|d| d.session.as_ref().is_none_or(|s| s.session.stopped))
    {
        return None;
    }
    let item = snapshot.board.items.iter().find(|i| &i.key == pr_key)?;
    if item.eligible_workflows.contains(&WorkflowKind::Defend) {
        Some(WorkflowKind::Defend)
    } else if item.eligible_workflows.contains(&WorkflowKind::Attack) {
        Some(WorkflowKind::Attack)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_desktop_direct_merge(
    buf: &mut Buffer,
    frame_area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    dm: &DirectMergeModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let keymap = &snapshot.config.keymap;
    let inner_w =
        usize::from(DESKTOP_PANEL_WIDTH.min(frame_area.width.saturating_sub(2))).saturating_sub(4);

    let slug = dm.pr_key.slug();
    let title = if dm.frozen_reason.is_some() {
        format!("Merge blocked {} {slug}", g.mid_dot)
    } else if dm.merge_queue {
        format!("Add to merge queue {} {slug}", g.mid_dot)
    } else {
        format!("Confirm merge {} {slug}", g.mid_dot)
    };
    let title_role = if dm.frozen_reason.is_some() {
        ThemeRole::Bad
    } else {
        ThemeRole::Text
    };

    let mut rows = Vec::new();
    let push_kv = |rows: &mut Vec<PanelRow>, label: &str, value: &str, val_style: Style| {
        let lbl = format!("{label:<10}");
        let val_w = inner_w.saturating_sub(10);
        for (i, seg) in wrap_text_to_width(value, val_w, val_w, theme)
            .into_iter()
            .enumerate()
        {
            let prefix = if i == 0 {
                lbl.clone()
            } else {
                "          ".to_owned()
            };
            rows.push(PanelRow::Runs {
                runs: vec![
                    StyledRun {
                        text: prefix,
                        style: theme.style(ThemeRole::Quiet),
                    },
                    StyledRun {
                        text: seg,
                        style: val_style,
                    },
                ],
                hits: Vec::new(),
                row_target: None,
                caret_col: None,
            });
        }
    };

    let target_clean = clean_single_line(&dm.base_branch);
    let action_desc = if dm.merge_queue {
        format!("Add to merge queue for {target_clean}")
    } else if let Some(method) = dm.method {
        method.describe(&target_clean)
    } else {
        format!("Merge into {target_clean}")
    };
    push_kv(
        &mut rows,
        "Action",
        &action_desc,
        theme.bold(ThemeRole::Text),
    );
    push_kv(
        &mut rows,
        "Commit",
        &dm.head_sha,
        theme.style(ThemeRole::Text),
    );

    let in_flight = overlay.in_flight.is_some_and(|t| {
        t.is_key_in_flight(&InFlightActionKey::DirectMerge {
            pr_key: dm.pr_key.clone(),
        })
    });

    if dm.merge_queue {
        push_kv(
            &mut rows,
            "Method",
            "GitHub merge queue",
            theme.style(ThemeRole::Quiet),
        );
    } else if dm.allowed_methods.len() > 1 {
        let mut runs = vec![StyledRun {
            text: format!("{:<10}", "Method"),
            style: theme.style(ThemeRole::Quiet),
        }];
        let mut hits = Vec::new();
        let mut col = 10usize;
        for (idx, &allowed) in dm.allowed_methods.iter().enumerate() {
            let opt_key = match idx {
                0 => format_primary_key(keymap, KeyAction::Option1),
                1 => format_primary_key(keymap, KeyAction::Option2),
                _ => format_primary_key(keymap, KeyAction::Option3),
            };
            let selected = dm.method == Some(allowed);
            let txt = if selected {
                format!("[{opt_key} {}]", allowed.label())
            } else {
                format!(" {opt_key} {} ", allowed.label())
            };
            let w = theme.display_width(&txt);
            if idx > 0 {
                runs.push(StyledRun {
                    text: " ".to_owned(),
                    style: theme.style(ThemeRole::Text),
                });
                col += 1;
            }
            runs.push(StyledRun {
                text: txt,
                style: if selected {
                    theme.bold(ThemeRole::Good)
                } else {
                    theme.style(ThemeRole::Quiet)
                },
            });
            if dm.frozen_reason.is_none() && !in_flight {
                hits.push(PanelHitSpan {
                    start_col: col,
                    width: w,
                    target: HitTarget::ModalSelectMergeMethod { method: allowed },
                });
            }
            col += w;
        }
        rows.push(PanelRow::Runs {
            runs,
            hits,
            row_target: None,
            caret_col: None,
        });
    } else if let Some(&only) = dm.allowed_methods.first() {
        push_kv(
            &mut rows,
            "Method",
            only.label(),
            theme.style(ThemeRole::Text),
        );
    }

    if let Some(detail) = snapshot.pr_details.get(&dm.pr_key) {
        for entry in riposte_core::pull::readiness_items(&detail.pull_request) {
            let label = match entry.kind {
                riposte_core::pull::ReadinessKind::Checks => "Checks",
                riposte_core::pull::ReadinessKind::Approvals
                | riposte_core::pull::ReadinessKind::ChangesRequested => "Reviews",
                riposte_core::pull::ReadinessKind::Threads => "Threads",
                riposte_core::pull::ReadinessKind::Mergeability
                | riposte_core::pull::ReadinessKind::Draft
                | riposte_core::pull::ReadinessKind::StackedBase => "Status",
                riposte_core::pull::ReadinessKind::Completeness => "Details",
            };
            let (glyph, role) = match entry.state {
                riposte_core::pull::ReadinessState::Pass => (g.pass, ThemeRole::Good),
                riposte_core::pull::ReadinessState::Pending => (g.pending, ThemeRole::Quiet),
                riposte_core::pull::ReadinessState::Fail => (g.fail, ThemeRole::Bad),
            };
            push_kv(
                &mut rows,
                label,
                &format!("{glyph} {}", entry.label),
                theme.style(role),
            );
        }
    }

    rows.push(PanelRow::Rule);
    let back_key = format_primary_key(keymap, KeyAction::Back);
    let fallback_workflow = dm
        .error_fallback
        .as_ref()
        .and_then(|_| direct_merge_fallback_workflow(snapshot, &dm.pr_key));
    let can_defend_fallback = fallback_workflow.is_some();
    let defend_lbl = fallback_workflow.map_or_else(String::new, |wf| {
        let name = wf.display_name();
        direct_merge_fallback_key(keymap, wf).map_or_else(
            || format!("[ Start {name} ]"),
            |key| format!("[ {} Start {name} ]", format_key_cap_with_glyphs(key, g)),
        )
    });

    if let Some(err) = &dm.error_fallback {
        push_wrapped_multiline(
            &mut rows,
            &clean_single_line(err),
            inner_w,
            "",
            theme.bold(ThemeRole::Bad),
            None,
            theme,
        );
    }

    if let Some(frozen) = &dm.frozen_reason {
        if dm.error_fallback.as_deref() != Some(frozen.as_str()) {
            push_wrapped_multiline(
                &mut rows,
                &clean_single_line(frozen),
                inner_w,
                "",
                theme.bold(ThemeRole::Bad),
                None,
                theme,
            );
        }
        if let Some(latest) = &dm.latest_sha {
            push_kv(
                &mut rows,
                "Latest",
                &clean_single_line(latest),
                theme.bold(ThemeRole::Text),
            );
        }
        rows.push(PanelRow::Blank);
        let close_lbl = format!("[ {back_key} Close ]");
        if can_defend_fallback {
            rows.push(build_two_action_row(
                defend_lbl,
                theme.bold(ThemeRole::Text),
                Some(HitTarget::ModalMergeFallbackDefend {
                    pr_key: dm.pr_key.clone(),
                }),
                close_lbl,
                theme.underlined(ThemeRole::Text),
                Some(HitTarget::ModalBack),
                inner_w,
                theme,
            ));
        } else {
            let cw = theme.display_width(&close_lbl);
            rows.push(PanelRow::Runs {
                runs: vec![StyledRun {
                    text: close_lbl,
                    style: theme.underlined(ThemeRole::Text),
                }],
                hits: vec![PanelHitSpan {
                    start_col: 0,
                    width: cw,
                    target: HitTarget::ModalBack,
                }],
                row_target: None,
                caret_col: None,
            });
        }
    } else {
        if in_flight {
            rows.push(PanelRow::single(
                "Merging pull request...".to_owned(),
                theme.style(ThemeRole::Quiet),
            ));
        } else if snapshot.refresh.signed_out {
            rows.push(PanelRow::single(
                "Signed out. Run gh auth login.".to_owned(),
                theme.bold(ThemeRole::Bad),
            ));
        } else if snapshot.refresh.offline_since.is_some() {
            rows.push(PanelRow::single(
                "Offline. Reconnect to merge this pull request.".to_owned(),
                theme.bold(ThemeRole::Bad),
            ));
        } else if !dm.merge_queue && dm.method.is_none() {
            rows.push(PanelRow::single(
                "Loading repository merge settings...".to_owned(),
                theme.style(ThemeRole::Quiet),
            ));
        } else {
            rows.push(PanelRow::single(
                "Merges directly via gh pr merge --match-head-commit.".to_owned(),
                theme.style(ThemeRole::Text),
            ));
        }

        rows.push(PanelRow::Blank);
        let confirm_key = format_primary_key(keymap, KeyAction::Confirm);
        let trailing_rows = if can_defend_fallback { 2 } else { 1 };
        let total_rows = rows.len().saturating_add(trailing_rows);
        let panel_rect = compute_desktop_panel_rect(frame_area, total_rows, None);
        let view_h = usize::from(panel_rect.height.saturating_sub(2));
        let will_see_end = modal.scroll.saturating_add(view_h) >= total_rows;
        let can_confirm = (dm.seen_end || will_see_end)
            && !in_flight
            && !snapshot.refresh.signed_out
            && snapshot.refresh.offline_since.is_none()
            && (dm.merge_queue || dm.method.is_some());

        let confirm_lbl = if dm.merge_queue {
            format!("[ {confirm_key} Add to merge queue ]")
        } else {
            format!("[ {confirm_key} Confirm merge ]")
        };
        let cancel_lbl = format!("[ {back_key} Cancel ]");
        let cancel_style = if dm.cancel_underlined {
            theme.underlined(ThemeRole::Text)
        } else {
            theme.style(ThemeRole::Text)
        };
        rows.push(build_two_action_row(
            confirm_lbl,
            if can_confirm {
                theme.bold(ThemeRole::Good)
            } else {
                theme.style(ThemeRole::Quiet)
            },
            can_confirm.then(|| HitTarget::ModalConfirmDirectMerge {
                pr_key: dm.pr_key.clone(),
                head_sha: dm.head_sha.clone(),
                base_branch: dm.base_branch.clone(),
                method: dm.method,
            }),
            cancel_lbl,
            cancel_style,
            Some(HitTarget::ModalBack),
            inner_w,
            theme,
        ));
        if can_defend_fallback {
            let dw = theme.display_width(&defend_lbl);
            rows.push(PanelRow::Runs {
                runs: vec![StyledRun {
                    text: defend_lbl,
                    style: theme.bold(ThemeRole::Text),
                }],
                hits: vec![PanelHitSpan {
                    start_col: 0,
                    width: dw,
                    target: HitTarget::ModalMergeFallbackDefend {
                        pr_key: dm.pr_key.clone(),
                    },
                }],
                row_target: None,
                caret_col: None,
            });
        }
    }

    render_desktop_panel(
        buf,
        frame_area,
        &title,
        title_role,
        false,
        &rows,
        modal.scroll,
        None,
        None,
        theme,
        hit_map,
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_phone_direct_merge(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    dm: &DirectMergeModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let prose_w = usize::from(area.width.saturating_sub(4));
    let hash_w = usize::from(area.width.saturating_sub(2));
    let view_h = usize::from(area.height.saturating_sub(3));
    let slug = dm.pr_key.slug();

    let title = if dm.frozen_reason.is_some() {
        "Merge blocked"
    } else if dm.merge_queue {
        "Add to merge queue"
    } else {
        "Confirm merge"
    };
    let title_role = if dm.frozen_reason.is_some() {
        ThemeRole::Bad
    } else {
        ThemeRole::Text
    };

    let mut blocks = Vec::new();
    let target_clean = clean_single_line(&dm.base_branch);
    let action_desc = if dm.merge_queue {
        format!("Add to merge queue for {target_clean}")
    } else if let Some(method) = dm.method {
        method.describe(&target_clean)
    } else {
        format!("Merge into {target_clean}")
    };
    push_phone_wrapped_multiline(
        &mut blocks,
        &action_desc,
        prose_w,
        theme.bold(ThemeRole::Text),
        false,
        false,
        theme,
    );
    blocks.push(PhoneSheetBlock::Blank);
    push_phone_wrapped_multiline(
        &mut blocks,
        "Commit",
        prose_w,
        theme.style(ThemeRole::Quiet),
        false,
        false,
        theme,
    );
    push_phone_wrapped_multiline(
        &mut blocks,
        &dm.head_sha,
        hash_w,
        theme.style(ThemeRole::Text),
        true,
        false,
        theme,
    );
    blocks.push(PhoneSheetBlock::Blank);

    let in_flight = overlay.in_flight.is_some_and(|t| {
        t.is_key_in_flight(&InFlightActionKey::DirectMerge {
            pr_key: dm.pr_key.clone(),
        })
    });

    if !dm.merge_queue && dm.allowed_methods.len() > 1 && dm.frozen_reason.is_none() {
        for &allowed in &dm.allowed_methods {
            let selected = dm.method == Some(allowed);
            let lbl = if selected {
                format!("{} {} (selected)", g.pass, allowed.label())
            } else {
                allowed.label().to_owned()
            };
            blocks.push(PhoneSheetBlock::Button {
                label: lbl,
                role: if selected {
                    ThemeRole::Good
                } else if in_flight {
                    ThemeRole::Quiet
                } else {
                    ThemeRole::Text
                },
                bold: selected,
                target: (!in_flight)
                    .then_some(HitTarget::ModalSelectMergeMethod { method: allowed }),
            });
        }
        blocks.push(PhoneSheetBlock::Blank);
    }

    if let Some(detail) = snapshot.pr_details.get(&dm.pr_key) {
        for entry in riposte_core::pull::readiness_items(&detail.pull_request) {
            let (glyph, role) = match entry.state {
                riposte_core::pull::ReadinessState::Pass => (g.pass, ThemeRole::Good),
                riposte_core::pull::ReadinessState::Pending => (g.pending, ThemeRole::Quiet),
                riposte_core::pull::ReadinessState::Fail => (g.fail, ThemeRole::Bad),
            };
            push_phone_wrapped_multiline(
                &mut blocks,
                &format!("{glyph} {}", entry.label),
                prose_w,
                theme.style(role),
                false,
                false,
                theme,
            );
        }
    }

    let mut bottom = Vec::new();
    let fallback_workflow = dm
        .error_fallback
        .as_ref()
        .and_then(|_| direct_merge_fallback_workflow(snapshot, &dm.pr_key));
    let can_defend_fallback = fallback_workflow.is_some();

    if let Some(err) = &dm.error_fallback {
        blocks.push(PhoneSheetBlock::Blank);
        push_phone_wrapped_multiline(
            &mut blocks,
            &clean_single_line(err),
            prose_w,
            theme.bold(ThemeRole::Bad),
            false,
            false,
            theme,
        );
    }

    if let Some(frozen) = &dm.frozen_reason {
        if dm.error_fallback.as_deref() != Some(frozen.as_str()) {
            blocks.push(PhoneSheetBlock::Blank);
            push_phone_wrapped_multiline(
                &mut blocks,
                &clean_single_line(frozen),
                prose_w,
                theme.bold(ThemeRole::Bad),
                false,
                false,
                theme,
            );
        }
        if let Some(latest) = &dm.latest_sha {
            push_phone_wrapped_multiline(
                &mut blocks,
                "Latest",
                prose_w,
                theme.style(ThemeRole::Quiet),
                false,
                false,
                theme,
            );
            push_phone_wrapped_multiline(
                &mut blocks,
                &clean_single_line(latest),
                hash_w,
                theme.bold(ThemeRole::Text),
                true,
                false,
                theme,
            );
        }
        let bottom_btn_count: usize = if can_defend_fallback { 2 } else { 1 };
        let bottom_h = bottom_btn_count.saturating_mul(3);
        let body_h_before: usize = blocks.iter().map(PhoneSheetBlock::height).sum();
        if body_h_before.saturating_add(bottom_h) > view_h {
            // Overflowing phone sheets replace the right header PR slug with paging controls, so
            // prepend PR identity at the top of the scrollable body.
            let mut id_blocks = Vec::new();
            push_phone_wrapped_multiline(
                &mut id_blocks,
                &slug,
                prose_w,
                theme.bold(ThemeRole::Text),
                false,
                false,
                theme,
            );
            blocks.splice(0..0, id_blocks);
        }
        if let Some(wf) = fallback_workflow {
            bottom.push(PhoneSheetBlock::Button {
                label: format!("Start {}", wf.display_name()),
                role: ThemeRole::Text,
                bold: true,
                target: Some(HitTarget::ModalMergeFallbackDefend {
                    pr_key: dm.pr_key.clone(),
                }),
            });
        }
        bottom.push(PhoneSheetBlock::Button {
            label: "Close".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::ModalBack),
        });
    } else {
        if in_flight {
            blocks.push(PhoneSheetBlock::Blank);
            push_phone_wrapped_multiline(
                &mut blocks,
                "Merging pull request...",
                prose_w,
                theme.style(ThemeRole::Quiet),
                false,
                false,
                theme,
            );
        } else if snapshot.refresh.signed_out {
            blocks.push(PhoneSheetBlock::Blank);
            push_phone_wrapped_multiline(
                &mut blocks,
                "Signed out. Run gh auth login.",
                prose_w,
                theme.bold(ThemeRole::Bad),
                false,
                false,
                theme,
            );
        } else if snapshot.refresh.offline_since.is_some() {
            blocks.push(PhoneSheetBlock::Blank);
            push_phone_wrapped_multiline(
                &mut blocks,
                "Offline. Reconnect to merge this pull request.",
                prose_w,
                theme.bold(ThemeRole::Bad),
                false,
                false,
                theme,
            );
        } else if !dm.merge_queue && dm.method.is_none() {
            blocks.push(PhoneSheetBlock::Blank);
            push_phone_wrapped_multiline(
                &mut blocks,
                "Loading repository merge settings...",
                prose_w,
                theme.style(ThemeRole::Quiet),
                false,
                false,
                theme,
            );
        }

        let bottom_btn_count: usize = if can_defend_fallback { 3 } else { 2 };
        let bottom_h = bottom_btn_count.saturating_mul(3);
        let body_h_before: usize = blocks.iter().map(PhoneSheetBlock::height).sum();
        if body_h_before.saturating_add(bottom_h) > view_h {
            // Overflowing phone sheets replace the right header PR slug with paging controls, so
            // prepend PR identity at the top of the scrollable body.
            let mut id_blocks = Vec::new();
            push_phone_wrapped_multiline(
                &mut id_blocks,
                &slug,
                prose_w,
                theme.bold(ThemeRole::Text),
                false,
                false,
                theme,
            );
            blocks.splice(0..0, id_blocks);
        }

        let body_h: usize = blocks.iter().map(PhoneSheetBlock::height).sum();
        let reached_now = if body_h.saturating_add(bottom_h) <= view_h {
            true
        } else {
            let mut heights: Vec<usize> = blocks.iter().map(PhoneSheetBlock::height).collect();
            heights.extend(std::iter::repeat_n(3, bottom_btn_count));
            let plan = resolve_phone_detail_pages(&heights, view_h, modal.scroll);
            plan.end_block >= heights.len()
        };
        let can_confirm = (dm.seen_end || reached_now)
            && !in_flight
            && !snapshot.refresh.signed_out
            && snapshot.refresh.offline_since.is_none()
            && (dm.merge_queue || dm.method.is_some());

        bottom.push(PhoneSheetBlock::Button {
            label: if dm.merge_queue {
                "Add to merge queue".to_owned()
            } else {
                "Confirm merge".to_owned()
            },
            role: if can_confirm {
                ThemeRole::Good
            } else {
                ThemeRole::Quiet
            },
            bold: can_confirm,
            target: can_confirm.then(|| HitTarget::ModalConfirmDirectMerge {
                pr_key: dm.pr_key.clone(),
                head_sha: dm.head_sha.clone(),
                base_branch: dm.base_branch.clone(),
                method: dm.method,
            }),
        });
        if let Some(wf) = fallback_workflow {
            bottom.push(PhoneSheetBlock::Button {
                label: format!("Start {}", wf.display_name()),
                role: ThemeRole::Text,
                bold: false,
                target: Some(HitTarget::ModalMergeFallbackDefend {
                    pr_key: dm.pr_key.clone(),
                }),
            });
        }
        bottom.push(PhoneSheetBlock::Button {
            label: "Cancel".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::ModalBack),
        });
    }

    render_phone_sheet(
        buf,
        area,
        title,
        title_role,
        Some(&slug),
        &blocks,
        &bottom,
        modal.scroll,
        None,
        overlay.feedback_message,
        theme,
        hit_map,
    )
}

// ---------------------------------------------------------------------------
// 3. Not-yet deferral dialog (desktop 64x11 & phone sheet)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_desktop_not_yet(
    buf: &mut Buffer,
    frame_area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    ny: &NotYetModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let keymap = &snapshot.config.keymap;
    let inner_w =
        usize::from(DESKTOP_PANEL_WIDTH.min(frame_area.width.saturating_sub(2))).saturating_sub(4);

    let title = format!(
        "Not yet {} {} {} {}",
        g.mid_dot,
        ny.provider.display_name(),
        g.mid_dot,
        ny.pr_key.slug()
    );
    let editing = ny.editor.is_some();
    let frozen = ny.frozen_reason.is_some();
    let in_flight = overlay.in_flight.is_some_and(|t| {
        t.is_key_in_flight(&InFlightActionKey::DecideHold {
            hold_id: ny.hold_id.clone(),
            revision: ny.revision,
        })
    });
    let presets_enabled = !editing && !frozen && !in_flight;

    let mut rows = vec![
        PanelRow::single(
            format!("{} will wait and ask again.", ny.provider.display_name()),
            theme.style(ThemeRole::Text),
        ),
        PanelRow::Blank,
    ];

    for (idx, preset) in NOT_YET_PRESETS.iter().enumerate() {
        let key_cap = format_option_key(keymap, idx);
        let style = if presets_enabled {
            theme.style(ThemeRole::Text)
        } else {
            theme.style(ThemeRole::Quiet)
        };
        rows.push(PanelRow::single_with_target(
            format!("{key_cap}  {preset}"),
            style,
            presets_enabled.then_some(HitTarget::ModalOption { index: idx }),
        ));
    }

    rows.push(PanelRow::Rule);
    let back_key = format_primary_key(keymap, KeyAction::Back);

    if let Some(reason) = &ny.frozen_reason {
        rows.push(PanelRow::single(
            clean_single_line(reason),
            theme.bold(ThemeRole::Bad),
        ));
        if let Some(ed) = &ny.editor {
            rows.push(build_editor_row("Note", ed, inner_w, true, theme));
        }
        let close_lbl = format!("[ {back_key} Close ]");
        let cw = theme.display_width(&close_lbl);
        rows.push(PanelRow::Runs {
            runs: vec![StyledRun {
                text: close_lbl,
                style: theme.underlined(ThemeRole::Text),
            }],
            hits: vec![PanelHitSpan {
                start_col: 0,
                width: cw,
                target: HitTarget::ModalBack,
            }],
            row_target: None,
            caret_col: None,
        });
    } else {
        let note_key = format_primary_key(keymap, KeyAction::Note);
        rows.push(PanelRow::single_with_target(
            format!("{note_key} Write note"),
            if presets_enabled {
                theme.style(ThemeRole::Text)
            } else {
                theme.style(ThemeRole::Quiet)
            },
            presets_enabled.then_some(HitTarget::ModalReply),
        ));
        if let Some(ed) = &ny.editor {
            rows.push(build_editor_row("Note", ed, inner_w, false, theme));
            let send_key = format_primary_key(keymap, KeyAction::Send);
            let can_send = !ed.is_empty() && !in_flight;
            rows.push(build_two_action_row(
                format!("{send_key} Send"),
                if can_send {
                    theme.bold(ThemeRole::Good)
                } else {
                    theme.style(ThemeRole::Quiet)
                },
                can_send.then_some(HitTarget::ModalSend),
                format!("{back_key} Back"),
                theme.style(ThemeRole::Text),
                Some(HitTarget::ModalBack),
                inner_w,
                theme,
            ));
        } else {
            let back_lbl = format!("{back_key} Back");
            let bw = theme.display_width(&back_lbl);
            rows.push(PanelRow::Runs {
                runs: vec![StyledRun {
                    text: back_lbl,
                    style: theme.style(ThemeRole::Quiet),
                }],
                hits: vec![PanelHitSpan {
                    start_col: 0,
                    width: bw,
                    target: HitTarget::ModalBack,
                }],
                row_target: None,
                caret_col: None,
            });
        }
    }

    render_desktop_panel(
        buf,
        frame_area,
        &title,
        ThemeRole::Text,
        false,
        &rows,
        modal.scroll,
        None,
        None,
        theme,
        hit_map,
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_phone_not_yet(
    buf: &mut Buffer,
    area: Rect,
    _snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    ny: &NotYetModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let prose_w = usize::from(area.width.saturating_sub(4));
    let slug = ny.pr_key.slug();
    let frozen = ny.frozen_reason.is_some();
    let in_flight = overlay.in_flight.is_some_and(|t| {
        t.is_key_in_flight(&InFlightActionKey::DecideHold {
            hold_id: ny.hold_id.clone(),
            revision: ny.revision,
        })
    });

    if let Some(ed) = &ny.editor {
        let mut blocks = vec![
            PhoneSheetBlock::single_prose(
                format!("{} will wait and ask again.", ny.provider.display_name()),
                theme.style(ThemeRole::Text),
            ),
            PhoneSheetBlock::Blank,
            PhoneSheetBlock::single_prose("Your note".to_owned(), theme.style(ThemeRole::Quiet)),
            PhoneSheetBlock::Rule,
        ];
        let caret = if frozen { "" } else { g.caret };
        let draft_line = format!(
            "{}{caret}",
            tail_to_width(ed.text(), prose_w.saturating_sub(1), theme)
        );
        let caret_col =
            (!frozen).then(|| theme.display_width(draft_line.trim_end_matches(g.caret)));
        blocks.push(PhoneSheetBlock::Prose {
            runs: vec![StyledRun {
                text: draft_line,
                style: theme.style(ThemeRole::Text),
            }],
            inset_one: false,
            centered: false,
            caret_col,
            hit: (!frozen).then_some(HitTarget::ModalEditorField),
        });
        if let Some(reason) = &ny.frozen_reason {
            blocks.push(PhoneSheetBlock::Blank);
            push_phone_wrapped_multiline(
                &mut blocks,
                &clean_single_line(reason),
                prose_w,
                theme.bold(ThemeRole::Bad),
                false,
                false,
                theme,
            );
        }
        let can_send = !frozen && !ed.is_empty() && !in_flight;
        let mut bottom = Vec::new();
        if !frozen {
            bottom.push(PhoneSheetBlock::Button {
                label: "Send".to_owned(),
                role: if can_send {
                    ThemeRole::Good
                } else {
                    ThemeRole::Quiet
                },
                bold: can_send,
                target: can_send.then_some(HitTarget::ModalSend),
            });
        }
        bottom.push(PhoneSheetBlock::Button {
            label: if frozen { "Close" } else { "Cancel" }.to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::ModalBack),
        });
        return render_phone_sheet(
            buf,
            area,
            "Write note",
            ThemeRole::Text,
            Some(&slug),
            &blocks,
            &bottom,
            modal.scroll,
            None,
            overlay.feedback_message,
            theme,
            hit_map,
        );
    }

    let active = !frozen && !in_flight;
    let mut blocks = vec![
        PhoneSheetBlock::single_prose(
            format!("{} will wait and ask again.", ny.provider.display_name()),
            theme.style(ThemeRole::Text),
        ),
        PhoneSheetBlock::Blank,
    ];
    if let Some(reason) = &ny.frozen_reason {
        push_phone_wrapped_multiline(
            &mut blocks,
            &clean_single_line(reason),
            prose_w,
            theme.bold(ThemeRole::Bad),
            false,
            false,
            theme,
        );
        blocks.push(PhoneSheetBlock::Button {
            label: "Close".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::ModalBack),
        });
    } else {
        for (idx, preset) in NOT_YET_PRESETS.iter().enumerate() {
            blocks.push(PhoneSheetBlock::Button {
                label: (*preset).to_owned(),
                role: if active {
                    ThemeRole::Text
                } else {
                    ThemeRole::Quiet
                },
                bold: false,
                target: active.then_some(HitTarget::ModalOption { index: idx }),
            });
        }
        blocks.push(PhoneSheetBlock::Button {
            label: "Write note".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: active.then_some(HitTarget::ModalReply),
        });
    }

    render_phone_sheet(
        buf,
        area,
        "Not yet",
        ThemeRole::Text,
        Some(&slug),
        &blocks,
        &[],
        modal.scroll,
        None,
        overlay.feedback_message,
        theme,
        hit_map,
    )
}

// ---------------------------------------------------------------------------
// 4. Coding Agent Picker (desktop 64x11 anchored & phone sheet)
// ---------------------------------------------------------------------------

struct EffectivePickerInfo {
    winner: AgentProvider,
    next_launch_line: String,
    fallback_line: String,
}

fn effective_picker_info(
    snapshot: &DashboardSnapshot,
    pr_key: &PrKey,
    picker_override: Option<(&PrKey, AgentProvider)>,
    theme: &Theme,
) -> EffectivePickerInfo {
    let g = theme.glyphs();
    let dot = g.mid_dot;
    let arrow = g.arrow_right;

    let base = snapshot.pr_details.get(pr_key).map(|d| &d.next_launch);
    match (picker_override, base) {
        (Some((ok, prov)), Some(nl)) if ok == pr_key => {
            let mut chain = vec![format!(
                "{} {dot} {}",
                nl.provider.display_name(),
                clean_single_line(&nl.winning_source.to_string())
            )];
            for (fp, fs) in &nl.fallbacks {
                chain.push(format!(
                    "{} {dot} {}",
                    fp.display_name(),
                    clean_single_line(&fs.to_string())
                ));
            }
            EffectivePickerInfo {
                winner: prov,
                next_launch_line: format!(
                    "{} {dot} {}",
                    prov.display_name(),
                    ProviderSource::Picker
                ),
                fallback_line: chain.join(&format!(" {arrow} ")),
            }
        }
        (_, Some(nl)) => {
            let mut chain = Vec::new();
            for (fp, fs) in &nl.fallbacks {
                chain.push(format!(
                    "{} {dot} {}",
                    fp.display_name(),
                    clean_single_line(&fs.to_string())
                ));
            }
            EffectivePickerInfo {
                winner: nl.provider,
                next_launch_line: format!(
                    "{} {dot} {}",
                    nl.provider.display_name(),
                    clean_single_line(&nl.winning_source.to_string())
                ),
                fallback_line: if chain.is_empty() {
                    "None".to_owned()
                } else {
                    chain.join(&format!(" {arrow} "))
                },
            }
        }
        (Some((ok, prov)), None) if ok == pr_key => EffectivePickerInfo {
            winner: prov,
            next_launch_line: format!("{} {dot} picker", prov.display_name()),
            fallback_line: "None".to_owned(),
        },
        _ => EffectivePickerInfo {
            winner: AgentProvider::Claude,
            next_launch_line: format!("Claude {dot} default"),
            fallback_line: "None".to_owned(),
        },
    }
}

fn provider_readiness_label(
    snapshot: &DashboardSnapshot,
    provider: AgentProvider,
    theme: &Theme,
) -> (String, ThemeRole, bool) {
    let g = theme.glyphs();
    let Some(r) = snapshot
        .provider_readiness
        .iter()
        .find(|pr| pr.provider == provider)
    else {
        return (format!("{} Ready", g.pass), ThemeRole::Good, true);
    };
    match &r.state {
        ProviderReadinessState::Ready => (format!("{} Ready", g.pass), ThemeRole::Good, true),
        ProviderReadinessState::NotSignedIn => {
            (format!("{} Sign in", g.pending), ThemeRole::Quiet, false)
        }
        ProviderReadinessState::MissingBinary => (
            format!("{} Missing {}", g.pending, clean_single_line(&r.binary)),
            ThemeRole::Quiet,
            false,
        ),
        ProviderReadinessState::SkillsMissing | ProviderReadinessState::SkillsMismatch { .. } => (
            format!("{} Install skills", g.pending),
            ThemeRole::Quiet,
            false,
        ),
        _ => (
            format!("{} {}", g.pending, clean_single_line(&r.reason)),
            ThemeRole::Quiet,
            false,
        ),
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_desktop_picker(
    buf: &mut Buffer,
    frame_area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    pk: &PickerModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let keymap = &snapshot.config.keymap;
    let inner_w =
        usize::from(DESKTOP_PANEL_WIDTH.min(frame_area.width.saturating_sub(2))).saturating_sub(4);

    let title = format!("Pick agent {} {}", g.mid_dot, pk.pr_key.slug());
    let info = effective_picker_info(snapshot, &pk.pr_key, overlay.picker_override, theme);

    let mut rows = vec![
        PanelRow::Runs {
            runs: vec![
                StyledRun {
                    text: "Next launch     ".to_owned(),
                    style: theme.style(ThemeRole::Quiet),
                },
                StyledRun {
                    text: truncate_to_width(
                        &info.next_launch_line,
                        inner_w.saturating_sub(16),
                        theme,
                    ),
                    style: theme.style(ThemeRole::Agent),
                },
            ],
            hits: Vec::new(),
            row_target: None,
            caret_col: None,
        },
        PanelRow::Runs {
            runs: vec![
                StyledRun {
                    text: "Fallback        ".to_owned(),
                    style: theme.style(ThemeRole::Quiet),
                },
                StyledRun {
                    text: truncate_to_width(&info.fallback_line, inner_w.saturating_sub(16), theme),
                    style: theme.style(ThemeRole::Quiet),
                },
            ],
            hits: Vec::new(),
            row_target: None,
            caret_col: None,
        },
        PanelRow::Rule,
    ];

    for (idx, provider) in AgentProvider::ALL.into_iter().enumerate() {
        let is_winner = provider == info.winner;
        let marker = if is_winner {
            format!("{} ", g.cursor)
        } else {
            "  ".to_owned()
        };
        let key_cap = format_option_key(keymap, idx);
        let name = format!("{:<15}", provider.display_name());
        let (status_txt, status_role, _ready) = provider_readiness_label(snapshot, provider, theme);
        rows.push(PanelRow::Runs {
            runs: vec![
                StyledRun {
                    text: marker,
                    style: if is_winner {
                        theme.bold(ThemeRole::Text)
                    } else {
                        theme.style(ThemeRole::Text)
                    },
                },
                StyledRun {
                    text: format!("{key_cap}  "),
                    style: theme.style(ThemeRole::Quiet),
                },
                StyledRun {
                    text: name,
                    style: if is_winner {
                        theme.bold(ThemeRole::Agent)
                    } else {
                        theme.style(ThemeRole::Agent)
                    },
                },
                StyledRun {
                    text: status_txt,
                    style: theme.style(status_role),
                },
            ],
            hits: Vec::new(),
            row_target: Some(HitTarget::ModalOption { index: idx }),
            caret_col: None,
        });
    }

    if let Some(remedy) = &pk.remedy_notice {
        rows.push(PanelRow::Rule);
        push_wrapped_multiline(
            &mut rows,
            &clean_single_line(remedy),
            inner_w,
            "",
            theme.style(ThemeRole::Bad),
            None,
            theme,
        );
    }

    rows.push(PanelRow::Rule);
    let reset_key = format_primary_key(keymap, KeyAction::ResetAgent);
    let back_key = format_primary_key(keymap, KeyAction::Back);
    rows.push(build_two_action_row(
        format!("{reset_key} Use configured agent"),
        theme.style(ThemeRole::Text),
        Some(HitTarget::PickerReset),
        format!("{back_key} Cancel"),
        theme.style(ThemeRole::Text),
        Some(HitTarget::ModalBack),
        inner_w,
        theme,
    ));

    render_desktop_panel(
        buf,
        frame_area,
        &title,
        ThemeRole::Text,
        false,
        &rows,
        modal.scroll,
        pk.anchor_rect,
        None,
        theme,
        hit_map,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_phone_picker(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    pk: &PickerModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let prose_w = usize::from(area.width.saturating_sub(4));
    let slug = pk.pr_key.slug();
    let info = effective_picker_info(snapshot, &pk.pr_key, overlay.picker_override, theme);

    let mut blocks = Vec::new();
    push_phone_wrapped_multiline(
        &mut blocks,
        &format!("Next launch: {}", info.next_launch_line),
        prose_w,
        theme.style(ThemeRole::Agent),
        false,
        false,
        theme,
    );
    push_phone_wrapped_multiline(
        &mut blocks,
        &format!("Fallback: {}", info.fallback_line),
        prose_w,
        theme.style(ThemeRole::Quiet),
        false,
        false,
        theme,
    );
    if let Some(remedy) = &pk.remedy_notice {
        push_phone_wrapped_multiline(
            &mut blocks,
            &clean_single_line(remedy),
            prose_w,
            theme.style(ThemeRole::Bad),
            false,
            false,
            theme,
        );
    }
    blocks.push(PhoneSheetBlock::Blank);

    for (idx, provider) in AgentProvider::ALL.into_iter().enumerate() {
        let is_winner = provider == info.winner;
        let (status_txt, status_role, _ready) = provider_readiness_label(snapshot, provider, theme);
        let prefix = if is_winner {
            format!("{} ", g.cursor)
        } else {
            String::new()
        };
        blocks.push(PhoneSheetBlock::Button {
            label: format!(
                "{prefix}{} {} {status_txt}",
                provider.display_name(),
                g.mid_dot
            ),
            role: if is_winner {
                ThemeRole::Agent
            } else {
                status_role
            },
            bold: is_winner,
            target: Some(HitTarget::ModalOption { index: idx }),
        });
    }
    blocks.push(PhoneSheetBlock::Button {
        label: "Use configured agent".to_owned(),
        role: ThemeRole::Text,
        bold: false,
        target: Some(HitTarget::PickerReset),
    });

    render_phone_sheet(
        buf,
        area,
        "Pick agent",
        ThemeRole::Text,
        Some(&slug),
        &blocks,
        &[],
        modal.scroll,
        None,
        overlay.feedback_message,
        theme,
        hit_map,
    )
}

// ---------------------------------------------------------------------------
// 5. Active Find filter (desktop 64x9 & phone sheet)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_desktop_search(
    buf: &mut Buffer,
    frame_area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    _overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    sr: &SearchModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let keymap = &snapshot.config.keymap;
    let inner_w =
        usize::from(DESKTOP_PANEL_WIDTH.min(frame_area.width.saturating_sub(2))).saturating_sub(4);

    let team_label = active_team_key(snapshot, ctx.active_team_index).unwrap_or("All");
    let title = format!("Find {} {team_label}", g.mid_dot);

    let filter = FindFilter::parse(sr.editor.text());
    let (matches, _) =
        visible_board_items_filtered(snapshot, ctx.active_team_index, true, Some(&filter));
    let count_label = match matches.len() {
        1 => "1 match".to_owned(),
        n => format!("{n} matches"),
    };
    let count_w = theme.display_width(&count_label);
    let prefix = "/ ";
    let caret_w = theme.display_width(g.caret);
    let query_budget = inner_w.saturating_sub(2 + caret_w + count_w + 2);
    let shown_query = tail_to_width(sr.editor.text(), query_budget, theme);
    let shown_w = theme.display_width(&shown_query);
    let gap = inner_w
        .saturating_sub(2 + shown_w + caret_w + count_w)
        .max(1);

    let mut rows = vec![
        PanelRow::Runs {
            runs: vec![
                StyledRun {
                    text: prefix.to_owned(),
                    style: theme.style(ThemeRole::Quiet),
                },
                StyledRun {
                    text: shown_query,
                    style: theme.style(ThemeRole::Text),
                },
                StyledRun {
                    text: g.caret.to_owned(),
                    style: theme.bold(ThemeRole::Text),
                },
                StyledRun {
                    text: " ".repeat(gap),
                    style: theme.style(ThemeRole::Text),
                },
                StyledRun {
                    text: count_label,
                    style: theme.style(ThemeRole::Quiet),
                },
            ],
            hits: vec![PanelHitSpan {
                start_col: 0,
                width: inner_w,
                target: HitTarget::ModalEditorField,
            }],
            row_target: None,
            caret_col: Some(2 + shown_w),
        },
        PanelRow::Rule,
    ];

    let row_inner_w = inner_w + 2;
    let repo_ctx = RepoDisplayContext::from_items(&snapshot.board.items);
    let mut selected_row_range: Option<(usize, usize)> = None;
    if matches.is_empty() {
        rows.push(PanelRow::single_with_target(
            "No matches. Clear filter.".to_owned(),
            theme.style(ThemeRole::Quiet),
            Some(HitTarget::SearchClear),
        ));
    } else {
        // Preview all matching rows grouped cleanly so Find remains scrollable across every match.
        let mut last_group = None;
        for item in &matches {
            if last_group != Some(item.group) {
                let grp_count = matches.iter().filter(|m| m.group == item.group).count();
                rows.push(PanelRow::GroupHeader {
                    group: item.group,
                    count: grp_count,
                });
                last_group = Some(item.group);
            }
            let selected = sr.preview_selected_pr.as_ref() == Some(&item.key);
            let item_start = rows.len();
            if item.group == AttentionGroup::DoneToday {
                for line in layout_done_pr_lines_with_repos(
                    item,
                    row_inner_w,
                    selected,
                    false,
                    Some(&filter),
                    &repo_ctx,
                    ctx.time_zone,
                    theme,
                ) {
                    rows.push(PanelRow::PrPreview {
                        pr_key: item.key.clone(),
                        line,
                    });
                }
            } else {
                for line in layout_open_pr_lines_with_repos(
                    item,
                    row_inner_w,
                    selected,
                    false,
                    Some(&filter),
                    &repo_ctx,
                    theme,
                ) {
                    rows.push(PanelRow::PrPreview {
                        pr_key: item.key.clone(),
                        line,
                    });
                }
            }
            if selected {
                selected_row_range = Some((item_start, rows.len()));
            }
        }
    }

    rows.push(PanelRow::Rule);
    let apply_key = format_primary_key(keymap, KeyAction::ApplyFilter);
    let back_key = format_primary_key(keymap, KeyAction::Back);
    let move_lbl = format!("{}{} Move", g.arrow_up, g.arrow_down);
    let apply_lbl = format!("{apply_key} Apply");
    let clear_lbl = "Clear".to_owned();
    let back_lbl = format!("{back_key} Back");

    let mw = theme.display_width(&move_lbl);
    let aw = theme.display_width(&apply_lbl);
    let cw = theme.display_width(&clear_lbl);
    let bw = theme.display_width(&back_lbl);
    let total = mw + aw + cw + bw;
    let space = inner_w.saturating_sub(total);
    let g1 = (space / 3).max(2);
    let g2 = (space / 3).max(2);
    let g3 = space.saturating_sub(g1 + g2).max(2);

    rows.push(PanelRow::Runs {
        runs: vec![
            StyledRun {
                text: move_lbl,
                style: theme.style(ThemeRole::Quiet),
            },
            StyledRun {
                text: " ".repeat(g1),
                style: theme.style(ThemeRole::Text),
            },
            StyledRun {
                text: apply_lbl,
                style: theme.bold(ThemeRole::Text),
            },
            StyledRun {
                text: " ".repeat(g2),
                style: theme.style(ThemeRole::Text),
            },
            StyledRun {
                text: clear_lbl,
                style: theme.style(ThemeRole::Text),
            },
            StyledRun {
                text: " ".repeat(g3),
                style: theme.style(ThemeRole::Text),
            },
            StyledRun {
                text: back_lbl,
                style: theme.style(ThemeRole::Text),
            },
        ],
        hits: vec![
            PanelHitSpan {
                start_col: mw + g1,
                width: aw,
                target: HitTarget::SearchApply,
            },
            PanelHitSpan {
                start_col: mw + g1 + aw + g2,
                width: cw,
                target: HitTarget::SearchClear,
            },
            PanelHitSpan {
                start_col: mw + g1 + aw + g2 + cw + g3,
                width: bw,
                target: HitTarget::ModalBack,
            },
        ],
        row_target: None,
        caret_col: None,
    });

    let mut scroll_req = modal.scroll;
    if sr.reveal_preview
        && let Some((sel_start, sel_end)) = selected_row_range
    {
        let rect = compute_desktop_panel_rect(frame_area, rows.len(), None);
        let view_h = usize::from(rect.height.saturating_sub(2));
        let max_scroll = rows.len().saturating_sub(view_h);
        scroll_req = scroll_req.min(max_scroll);
        if sel_start < scroll_req {
            scroll_req = sel_start;
        } else if sel_end > scroll_req + view_h {
            scroll_req = sel_end.saturating_sub(view_h).min(max_scroll);
        }
    }

    render_desktop_panel(
        buf,
        frame_area,
        &title,
        ThemeRole::Text,
        false,
        &rows,
        scroll_req,
        None,
        None,
        theme,
        hit_map,
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_phone_search(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    sr: &SearchModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let prose_w = usize::from(area.width.saturating_sub(4));
    let team_label = active_team_key(snapshot, ctx.active_team_index).unwrap_or("All");
    let title = format!("Find {} {team_label}", g.mid_dot);

    let filter = FindFilter::parse(sr.editor.text());
    let (matches, _) =
        visible_board_items_filtered(snapshot, ctx.active_team_index, true, Some(&filter));
    let count_label = match matches.len() {
        1 => "1 match".to_owned(),
        n => format!("{n} matches"),
    };

    let shown = tail_to_width(sr.editor.text(), prose_w.saturating_sub(3), theme);
    let caret_col = 2 + theme.display_width(&shown);
    let mut blocks = vec![
        PhoneSheetBlock::Prose {
            runs: vec![
                StyledRun {
                    text: "/ ".to_owned(),
                    style: theme.style(ThemeRole::Quiet),
                },
                StyledRun {
                    text: shown,
                    style: theme.style(ThemeRole::Text),
                },
                StyledRun {
                    text: g.caret.to_owned(),
                    style: theme.bold(ThemeRole::Text),
                },
            ],
            inset_one: false,
            centered: false,
            caret_col: Some(caret_col),
            hit: Some(HitTarget::ModalEditorField),
        },
        PhoneSheetBlock::Rule,
        PhoneSheetBlock::Button {
            label: "Apply".to_owned(),
            role: ThemeRole::Good,
            bold: true,
            target: Some(HitTarget::SearchApply),
        },
        PhoneSheetBlock::Button {
            label: "Clear".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::SearchClear),
        },
    ];

    let card_width = usize::from(area.width);
    let repo_ctx = RepoDisplayContext::from_items(&snapshot.board.items);
    let mut selected_block_idx: Option<usize> = None;
    if matches.is_empty() {
        blocks.push(PhoneSheetBlock::Prose {
            runs: vec![StyledRun {
                text: "No matches. Clear filter.".to_owned(),
                style: theme.style(ThemeRole::Quiet),
            }],
            inset_one: false,
            centered: false,
            caret_col: None,
            hit: Some(HitTarget::SearchClear),
        });
    } else {
        let mut last_group = None;
        for item in &matches {
            if last_group != Some(item.group) {
                let grp_count = matches.iter().filter(|m| m.group == item.group).count();
                blocks.push(PhoneSheetBlock::GroupHeader {
                    group: item.group,
                    count: grp_count,
                });
                last_group = Some(item.group);
            }
            let selected = sr.preview_selected_pr.as_ref() == Some(&item.key);
            let card = layout_phone_card_styled(
                item,
                card_width,
                selected,
                false,
                Some(&filter),
                &repo_ctx,
                ctx.time_zone,
                theme,
            );
            if selected {
                selected_block_idx = Some(blocks.len());
            }
            blocks.push(PhoneSheetBlock::PrCard {
                pr_key: item.key.clone(),
                card,
                selected,
            });
        }
    }

    let mut scroll_req = modal.scroll;
    if sr.reveal_preview
        && let Some(target_block) = selected_block_idx
    {
        let view_h = usize::from(area.height.saturating_sub(3));
        let heights: Vec<usize> = blocks.iter().map(PhoneSheetBlock::height).collect();
        let current_plan = resolve_phone_detail_pages(&heights, view_h, scroll_req);
        if target_block < current_plan.start_block || target_block >= current_plan.end_block {
            scroll_req = phone_page_scroll_for_block(&heights, view_h, target_block);
        }
    }

    render_phone_sheet(
        buf,
        area,
        &title,
        ThemeRole::Text,
        Some(&count_label),
        &blocks,
        &[],
        scroll_req,
        None,
        overlay.feedback_message,
        theme,
        hit_map,
    )
}

// ---------------------------------------------------------------------------
// 6. Dynamic Keybinding Help (desktop 64x16 scrollable & phone sheet)
// ---------------------------------------------------------------------------

/// Computes plain-English reasons for board actions currently unavailable on `selected_pr`.
pub(crate) fn unavailable_board_action_reasons(
    snapshot: &DashboardSnapshot,
    selected_pr: Option<&PrKey>,
) -> Vec<(KeyAction, &'static str, &'static str)> {
    let mut out = Vec::new();
    let item = selected_pr.and_then(|k| snapshot.board.items.iter().find(|it| &it.key == k));
    let detail = selected_pr.and_then(|k| snapshot.pr_details.get(k));

    let has_hold = detail.is_some_and(|d| d.open_hold.is_some());
    let has_stop = detail.is_some_and(|d| d.session.as_ref().is_some_and(|s| s.can_stop));
    let has_attach = detail.is_some_and(|d| d.session.as_ref().is_some_and(|s| s.can_attach));

    if !has_hold {
        out.push((KeyAction::GoAhead, "Go ahead", "No go-ahead pending."));
        out.push((KeyAction::NotYet, "Not yet", "No go-ahead pending."));
    }
    if !has_stop {
        out.push((KeyAction::Stop, "Stop session", "No session to stop."));
    }
    if !has_attach {
        out.push((
            KeyAction::Agent,
            "Open agent",
            "No active agent session on this PR.",
        ));
    }
    if let Some(it) = item
        && it.group != AttentionGroup::DoneToday
    {
        if it.role == Role::Author {
            out.push((KeyAction::Start, "Attack", "Attack is for teammates' PRs."));
        } else {
            out.push((KeyAction::Start, "Defend", "Defend is for your own PRs."));
        }
        if !it.eligible_workflows.contains(&WorkflowKind::Fleche) {
            out.push((
                KeyAction::Fleche,
                "Fl\u{00E8}che",
                "Fl\u{00E8}che is for bot updates.",
            ));
        }
    }
    out
}

fn format_unavailable_action_key(keymap: &Keymap, action: KeyAction, label: &str) -> String {
    if action == KeyAction::Start && label == "Defend" {
        let keys = keymap.keys_for(KeyAction::Start);
        if let Some(second) = keys.get(1) {
            return format_key_cap(*second);
        }
    }
    format_primary_key(keymap, action)
}

const TAB_COUNT_HELP: &str = "Tab counts show Needs you before filtering.";

#[allow(clippy::too_many_lines)]
fn help_binding_lines(
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
) -> Vec<(String, String)> {
    let km = &snapshot.config.keymap;
    let g = ctx.theme.glyphs();

    let up_keys = km.keys_for(KeyAction::Up);
    let dn_keys = km.keys_for(KeyAction::Down);
    let up_dn = if up_keys.len() > 1 && dn_keys.len() > 1 {
        format!(
            "{}{} / {} {}",
            format_key_cap_with_glyphs(up_keys[0], g),
            format_key_cap_with_glyphs(dn_keys[0], g),
            format_key_cap_with_glyphs(up_keys[1], g),
            format_key_cap_with_glyphs(dn_keys[1], g),
        )
    } else {
        format!(
            "{} / {}",
            up_keys
                .first()
                .map_or_else(String::new, |k| format_key_cap_with_glyphs(*k, g)),
            dn_keys
                .first()
                .map_or_else(String::new, |k| format_key_cap_with_glyphs(*k, g)),
        )
    };
    let prev_keys = km.keys_for(KeyAction::PreviousTeam);
    let next_keys = km.keys_for(KeyAction::NextTeam);
    let prev_p = prev_keys
        .first()
        .map_or_else(String::new, |k| format_key_cap_with_glyphs(*k, g));
    let next_p = next_keys
        .first()
        .map_or_else(String::new, |k| format_key_cap_with_glyphs(*k, g));
    let team_lr = if next_keys.len() > 1 {
        format!(
            "{prev_p}{next_p} / {}",
            format_key_cap_with_glyphs(next_keys[1], g),
        )
    } else if prev_keys.len() > 1 {
        format!(
            "{prev_p}{next_p} / {}",
            format_key_cap_with_glyphs(prev_keys[1], g),
        )
    } else {
        format!("{prev_p} / {next_p}")
    };
    let team_0 = format_primary_key(km, KeyAction::Team0);
    let team_range = format!(
        "{}{}{}",
        format_primary_key(km, KeyAction::Team1),
        g.en_dash,
        format_primary_key(km, KeyAction::Team9)
    );
    let page_keys = format!(
        "{}/{}",
        format_primary_key(km, KeyAction::PageUp),
        format_primary_key(km, KeyAction::PageDown)
    );

    let start_keys = format_all_keys(km, KeyAction::Start, g);
    let start_auto_keys = format_all_keys(km, KeyAction::StartAuto, g);
    let fleche_keys = format!(
        "{} / {}",
        format_primary_key(km, KeyAction::Fleche),
        format_primary_key(km, KeyAction::FlecheAuto)
    );

    vec![
        (up_dn, "Move".to_owned()),
        (team_lr, "Team".to_owned()),
        (team_0, "All".to_owned()),
        (team_range, "Jump to team".to_owned()),
        (
            format_primary_key(km, KeyAction::Main),
            "Main action".to_owned(),
        ),
        (
            format_primary_key(km, KeyAction::Details),
            "Details".to_owned(),
        ),
        (format_primary_key(km, KeyAction::Find), "Find".to_owned()),
        (
            format_primary_key(km, KeyAction::More),
            "Done today".to_owned(),
        ),
        (page_keys, "Scroll details".to_owned()),
        (
            format_primary_key(km, KeyAction::Refresh),
            "Refresh".to_owned(),
        ),
        (start_keys, "Start (hold)".to_owned()),
        (start_auto_keys, "Start (auto)".to_owned()),
        (fleche_keys, "Fl\u{00E8}che hold/auto".to_owned()),
        (
            format_primary_key(km, KeyAction::PickAgent),
            "Pick agent".to_owned(),
        ),
        (
            format_primary_key(km, KeyAction::GoAhead),
            "Go ahead".to_owned(),
        ),
        (
            format_primary_key(km, KeyAction::Merge),
            "Merge ready PR".to_owned(),
        ),
        (
            format_primary_key(km, KeyAction::NotYet),
            "Not yet".to_owned(),
        ),
        (
            format_primary_key(km, KeyAction::Agent),
            "Open agent".to_owned(),
        ),
        (
            format_primary_key(km, KeyAction::Stop),
            "Stop session".to_owned(),
        ),
        (
            format_primary_key(km, KeyAction::Browser),
            "Open browser".to_owned(),
        ),
        (format_primary_key(km, KeyAction::Week), "Week".to_owned()),
        (
            format_primary_key(km, KeyAction::Notices),
            "Notices".to_owned(),
        ),
        (
            format_primary_key(km, KeyAction::Confirm),
            "Confirm go ahead".to_owned(),
        ),
        (
            format_primary_key(km, KeyAction::ConfirmStop),
            "Confirm stop".to_owned(),
        ),
        (
            format_primary_key(km, KeyAction::Acknowledge),
            "Acknowledge auto".to_owned(),
        ),
        (format_primary_key(km, KeyAction::Quit), "Quit".to_owned()),
        (format_primary_key(km, KeyAction::Back), "Back".to_owned()),
    ]
}

#[allow(clippy::too_many_lines)]
fn render_desktop_help(
    buf: &mut Buffer,
    frame_area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    modal: &ModalFrame,
    hp: &HelpModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let keymap = &snapshot.config.keymap;
    let inner_w =
        usize::from(DESKTOP_PANEL_WIDTH.min(frame_area.width.saturating_sub(2))).saturating_sub(4);

    let title = format!("Help {} {}", g.mid_dot, clean_single_line(&hp.origin_label));
    let entries = help_binding_lines(snapshot, ctx);
    let col_w = inner_w / 2;

    let mut rows = Vec::new();
    let format_pair = |left: &(String, String), right: Option<&(String, String)>| -> PanelRow {
        let mut runs = Vec::new();
        let l_key = truncate_to_width(&left.0, 12, theme);
        let l_pad = 13usize.saturating_sub(theme.display_width(&l_key)).max(1);
        let l_desc = truncate_to_width(&left.1, col_w.saturating_sub(14), theme);
        let l_total = theme.display_width(&l_key) + l_pad + theme.display_width(&l_desc);
        runs.push(StyledRun {
            text: l_key,
            style: theme.bold(ThemeRole::Text),
        });
        runs.push(StyledRun {
            text: " ".repeat(l_pad),
            style: theme.style(ThemeRole::Text),
        });
        runs.push(StyledRun {
            text: l_desc,
            style: theme.style(ThemeRole::Quiet),
        });

        if let Some(r) = right {
            let mid_pad = col_w.saturating_sub(l_total).max(2);
            let r_key = truncate_to_width(&r.0, 10, theme);
            let r_pad = 11usize.saturating_sub(theme.display_width(&r_key)).max(1);
            let r_desc = truncate_to_width(&r.1, inner_w.saturating_sub(col_w + 11), theme);
            runs.push(StyledRun {
                text: " ".repeat(mid_pad),
                style: theme.style(ThemeRole::Text),
            });
            runs.push(StyledRun {
                text: r_key,
                style: theme.bold(ThemeRole::Text),
            });
            runs.push(StyledRun {
                text: " ".repeat(r_pad),
                style: theme.style(ThemeRole::Text),
            });
            runs.push(StyledRun {
                text: r_desc,
                style: theme.style(ThemeRole::Quiet),
            });
        }
        PanelRow::Runs {
            runs,
            hits: Vec::new(),
            row_target: None,
            caret_col: None,
        }
    };

    for chunk in entries[..10].chunks(2) {
        rows.push(format_pair(&chunk[0], chunk.get(1)));
    }
    rows.push(PanelRow::single(
        TAB_COUNT_HELP.to_owned(),
        theme.style(ThemeRole::Quiet),
    ));
    for chunk in entries[10..14].chunks(2) {
        rows.push(format_pair(&chunk[0], chunk.get(1)));
    }
    rows.push(PanelRow::single(
        "Hold asks before approval or merge. Auto skips that step.".to_owned(),
        theme.style(ThemeRole::Quiet),
    ));
    let body_end = entries.len().saturating_sub(2);
    for chunk in entries[14..body_end].chunks(2) {
        rows.push(format_pair(&chunk[0], chunk.get(1)));
    }

    let unavailable = unavailable_board_action_reasons(snapshot, ctx.selected_pr);
    if !unavailable.is_empty() {
        rows.push(PanelRow::Rule);
        rows.push(PanelRow::single(
            "Unavailable on this PR".to_owned(),
            theme.style(ThemeRole::Text),
        ));
        for (act, label, reason) in unavailable {
            let k = format_unavailable_action_key(keymap, act, label);
            let line = format!("{k}  {label} {} {reason}", g.em_dash);
            push_wrapped_multiline(
                &mut rows,
                &line,
                inner_w,
                "",
                theme.style(ThemeRole::Quiet),
                None,
                theme,
            );
        }
    }

    rows.push(PanelRow::Rule);
    let quit_k = format_primary_key(keymap, KeyAction::Quit);
    let back_k = format_primary_key(keymap, KeyAction::Back);
    rows.push(build_two_action_row(
        format!("{quit_k}  Quit"),
        theme.style(ThemeRole::Quiet),
        None,
        format!("{back_k}  Close"),
        theme.style(ThemeRole::Text),
        Some(HitTarget::ModalBack),
        inner_w,
        theme,
    ));

    render_desktop_panel(
        buf,
        frame_area,
        &title,
        ThemeRole::Text,
        false,
        &rows,
        modal.scroll,
        None,
        None,
        theme,
        hit_map,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_phone_help(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    hp: &HelpModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let keymap = &snapshot.config.keymap;
    let prose_w = usize::from(area.width.saturating_sub(4));
    let title = format!("Help {} {}", g.mid_dot, clean_single_line(&hp.origin_label));

    let mut blocks = Vec::new();
    push_phone_wrapped_multiline(
        &mut blocks,
        TAB_COUNT_HELP,
        prose_w,
        theme.style(ThemeRole::Quiet),
        false,
        false,
        theme,
    );
    for (keys, desc) in help_binding_lines(snapshot, ctx) {
        let line = format!("{keys}  {desc}");
        push_phone_wrapped_multiline(
            &mut blocks,
            &line,
            prose_w,
            theme.style(ThemeRole::Text),
            false,
            false,
            theme,
        );
    }
    let unavailable = unavailable_board_action_reasons(snapshot, ctx.selected_pr);
    if !unavailable.is_empty() {
        blocks.push(PhoneSheetBlock::Rule);
        blocks.push(PhoneSheetBlock::single_prose(
            "Unavailable on this PR".to_owned(),
            theme.bold(ThemeRole::Text),
        ));
        for (act, label, reason) in unavailable {
            let k = format_unavailable_action_key(keymap, act, label);
            push_phone_wrapped_multiline(
                &mut blocks,
                &format!("{k} {label}: {reason}"),
                prose_w,
                theme.style(ThemeRole::Quiet),
                false,
                false,
                theme,
            );
        }
    }

    render_phone_sheet(
        buf,
        area,
        &title,
        ThemeRole::Text,
        None,
        &blocks,
        &[],
        modal.scroll,
        None,
        overlay.feedback_message,
        theme,
        hit_map,
    )
}

// ---------------------------------------------------------------------------
// 7. Stop confirmation dialog (desktop 64x6 & phone sheet)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_desktop_stop(
    buf: &mut Buffer,
    frame_area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    st: &StopModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let keymap = &snapshot.config.keymap;
    let inner_w =
        usize::from(DESKTOP_PANEL_WIDTH.min(frame_area.width.saturating_sub(2))).saturating_sub(4);

    let title = format!("Stop session {} {}", g.mid_dot, st.pr_key.slug());
    let back_key = format_primary_key(keymap, KeyAction::Back);
    let mut rows = Vec::new();

    if let Some(reason) = &st.frozen_reason {
        push_wrapped_multiline(
            &mut rows,
            &clean_single_line(reason),
            inner_w,
            "",
            theme.bold(ThemeRole::Bad),
            None,
            theme,
        );
        rows.push(PanelRow::Blank);
        let close_lbl = format!("[ {back_key} Close ]");
        let cw = theme.display_width(&close_lbl);
        rows.push(PanelRow::Runs {
            runs: vec![StyledRun {
                text: close_lbl,
                style: theme.underlined(ThemeRole::Text),
            }],
            hits: vec![PanelHitSpan {
                start_col: 0,
                width: cw,
                target: HitTarget::ModalBack,
            }],
            row_target: None,
            caret_col: None,
        });
    } else {
        push_wrapped_multiline(
            &mut rows,
            &format!(
                "Stop {} on {}?",
                st.provider.display_name(),
                clean_single_line(&st.title)
            ),
            inner_w,
            "",
            theme.bold(ThemeRole::Text),
            None,
            theme,
        );
        push_wrapped_multiline(
            &mut rows,
            &format!(
                "The PR stays open. {} will stop {}.",
                st.provider.display_name(),
                clean_single_line(&st.activity_phrase)
            ),
            inner_w,
            "",
            theme.style(ThemeRole::Quiet),
            None,
            theme,
        );
        rows.push(PanelRow::Blank);

        let confirm_key = format_primary_key(keymap, KeyAction::ConfirmStop);
        let in_flight = overlay.in_flight.is_some_and(|t| {
            t.is_key_in_flight(&InFlightActionKey::StopSession {
                session_id: st.session_id.clone(),
            })
        });
        let cancel_style = if st.cancel_underlined {
            theme.underlined(ThemeRole::Text)
        } else {
            theme.style(ThemeRole::Text)
        };
        rows.push(build_two_action_row(
            format!("[ {confirm_key} Confirm stop ]"),
            if in_flight {
                theme.style(ThemeRole::Quiet)
            } else {
                theme.bold(ThemeRole::Bad)
            },
            (!in_flight).then(|| HitTarget::ModalConfirmStop {
                session_id: st.session_id.clone(),
                pr_key: st.pr_key.clone(),
            }),
            format!("[ {back_key} Cancel ]"),
            cancel_style,
            Some(HitTarget::ModalBack),
            inner_w,
            theme,
        ));
    }

    render_desktop_panel(
        buf,
        frame_area,
        &title,
        if st.frozen_reason.is_some() {
            ThemeRole::Bad
        } else {
            ThemeRole::Text
        },
        false,
        &rows,
        modal.scroll,
        None,
        None,
        theme,
        hit_map,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_phone_stop(
    buf: &mut Buffer,
    area: Rect,
    _snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    st: &StopModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let prose_w = usize::from(area.width.saturating_sub(4));
    let slug = st.pr_key.slug();
    let mut blocks = Vec::new();
    let mut bottom = Vec::new();

    if let Some(reason) = &st.frozen_reason {
        push_phone_wrapped_multiline(
            &mut blocks,
            &clean_single_line(reason),
            prose_w,
            theme.bold(ThemeRole::Bad),
            false,
            false,
            theme,
        );
        bottom.push(PhoneSheetBlock::Button {
            label: "Close".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::ModalBack),
        });
    } else {
        push_phone_wrapped_multiline(
            &mut blocks,
            &format!(
                "Stop {} on {}?",
                st.provider.display_name(),
                clean_single_line(&st.title)
            ),
            prose_w,
            theme.bold(ThemeRole::Text),
            false,
            false,
            theme,
        );
        blocks.push(PhoneSheetBlock::Blank);
        push_phone_wrapped_multiline(
            &mut blocks,
            &format!(
                "The PR stays open. {} will stop {}.",
                st.provider.display_name(),
                clean_single_line(&st.activity_phrase)
            ),
            prose_w,
            theme.style(ThemeRole::Quiet),
            false,
            false,
            theme,
        );

        let in_flight = overlay.in_flight.is_some_and(|t| {
            t.is_key_in_flight(&InFlightActionKey::StopSession {
                session_id: st.session_id.clone(),
            })
        });
        bottom.push(PhoneSheetBlock::Button {
            label: "Confirm stop".to_owned(),
            role: if in_flight {
                ThemeRole::Quiet
            } else {
                ThemeRole::Bad
            },
            bold: !in_flight,
            target: (!in_flight).then(|| HitTarget::ModalConfirmStop {
                session_id: st.session_id.clone(),
                pr_key: st.pr_key.clone(),
            }),
        });
        bottom.push(PhoneSheetBlock::Button {
            label: "Cancel".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::ModalBack),
        });
    }

    render_phone_sheet(
        buf,
        area,
        "Stop session",
        if st.frozen_reason.is_some() {
            ThemeRole::Bad
        } else {
            ThemeRole::Text
        },
        Some(&slug),
        &blocks,
        &bottom,
        modal.scroll,
        None,
        overlay.feedback_message,
        theme,
        hit_map,
    )
}

// ---------------------------------------------------------------------------
// 8. Complete Notices sheet & scroll-to-acknowledge finish = "auto" warning
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_desktop_notices_sheet(
    buf: &mut Buffer,
    frame_area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    nt: &NoticesModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let keymap = &snapshot.config.keymap;
    let inner_w =
        usize::from(DESKTOP_PANEL_WIDTH.min(frame_area.width.saturating_sub(2))).saturating_sub(4);

    let mut rows = Vec::new();
    let mut auto_scopes_end_idx = None;
    let mut ack_placeholder_idx = None;
    let has_auto = snapshot.config.auto_exposure.is_some();

    // 1. Pinned finish = "auto" exposure (ALWAYS first, wrapping every team & repo completely).
    if let Some(exp) = &snapshot.config.auto_exposure {
        rows.push(PanelRow::single(
            format!("Needs you {} Auto enabled", g.mid_dot),
            theme.bold(ThemeRole::NeedsYou),
        ));
        rows.push(PanelRow::single(
            "No prompt to approve or merge.".to_owned(),
            theme.style(ThemeRole::Text),
        ));
        rows.push(PanelRow::Blank);
        rows.push(PanelRow::single(
            "Teams and repositories".to_owned(),
            theme.style(ThemeRole::Quiet),
        ));
        for team in &exp.newly_exposed_teams {
            push_prefixed_wrapped_panel_rows(
                &mut rows,
                "  Team  ",
                "        ",
                team,
                inner_w,
                theme.bold(ThemeRole::NeedsYou),
                theme,
            );
        }
        for repo in &exp.newly_exposed_repos {
            push_prefixed_wrapped_panel_rows(
                &mut rows,
                "  Repo  ",
                "        ",
                repo,
                inner_w,
                theme.style(ThemeRole::Text),
                theme,
            );
        }
        let end_idx = rows.len().saturating_sub(1);
        auto_scopes_end_idx = Some(end_idx);

        rows.push(PanelRow::Blank);
        // Placeholder patched once full panel height and final wrapped-line visibility are known.
        ack_placeholder_idx = Some(rows.len());
        rows.push(PanelRow::Blank);
    }

    // 2. Config reload error.
    if let Some(err) = &snapshot.config.reload_error {
        if !rows.is_empty() {
            rows.push(PanelRow::Rule);
        }
        let filename = err
            .file
            .file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| "config.toml".to_owned(), clean_single_line);
        rows.push(PanelRow::single(
            format!("Config error {} line {} in {filename}", g.mid_dot, err.line),
            theme.bold(ThemeRole::Bad),
        ));
        push_wrapped_multiline(
            &mut rows,
            &clean_single_line(&err.message),
            inner_w,
            "",
            theme.style(ThemeRole::Text),
            None,
            theme,
        );
        if let Some(sug) = &err.suggestion {
            push_wrapped_multiline(
                &mut rows,
                &clean_single_line(sug),
                inner_w,
                "",
                theme.style(ThemeRole::Quiet),
                None,
                theme,
            );
        }
    }

    // 3. Signed out.
    if snapshot.refresh.signed_out {
        if !rows.is_empty() {
            rows.push(PanelRow::Rule);
        }
        rows.push(PanelRow::single(
            "Signed out".to_owned(),
            theme.bold(ThemeRole::Bad),
        ));
        rows.push(PanelRow::single(
            "Run gh auth login, then refresh.".to_owned(),
            theme.style(ThemeRole::Text),
        ));
    }

    // 4. Offline.
    if let Some(since) = snapshot.refresh.offline_since {
        if !rows.is_empty() {
            rows.push(PanelRow::Rule);
        }
        let hhmm = format_local_hhmm(since, ctx.time_zone);
        rows.push(PanelRow::single(
            format!("Offline since {hhmm}"),
            theme.bold(ThemeRole::Text),
        ));
        let msg = if snapshot.refresh.has_cache {
            "Showing saved PRs. Refresh to retry."
        } else {
            "No saved PRs. Refresh when online."
        };
        rows.push(PanelRow::single(
            msg.to_owned(),
            theme.style(ThemeRole::Quiet),
        ));
    }

    // 5. Rate limited.
    if snapshot.refresh.rate_limited {
        if !rows.is_empty() {
            rows.push(PanelRow::Rule);
        }
        let msg = snapshot.refresh.rate_limit_retry_at.map_or_else(
            || "Rate limited. Retrying soon.".to_owned(),
            |r| {
                format!(
                    "Rate limited. Retrying at {}.",
                    format_local_hhmm(r, ctx.time_zone)
                )
            },
        );
        rows.push(PanelRow::single(msg, theme.style(ThemeRole::Text)));
    }

    // 6. Weekly report reminder.
    if snapshot.report.reminder_due {
        if !rows.is_empty() {
            rows.push(PanelRow::Rule);
        }
        rows.push(PanelRow::single(
            "Time to draft your weekly report.".to_owned(),
            theme.style(ThemeRole::Text),
        ));
    }

    // Optional full feedback text.
    if let Some(fb) = &nt.full_feedback_text {
        if !rows.is_empty() {
            rows.push(PanelRow::Rule);
        }
        push_wrapped_multiline(
            &mut rows,
            &clean_single_line(fb),
            inner_w,
            "",
            theme.style(ThemeRole::Text),
            None,
            theme,
        );
    }

    if rows.is_empty() {
        rows.push(PanelRow::single(
            "No active notices.".to_owned(),
            theme.style(ThemeRole::Quiet),
        ));
    }

    rows.push(PanelRow::Rule);
    let back_key = format_primary_key(keymap, KeyAction::Back);
    let close_lbl = format!("[ {back_key} Close ]");
    let cw = theme.display_width(&close_lbl);
    rows.push(PanelRow::Runs {
        runs: vec![StyledRun {
            text: close_lbl,
            style: theme.style(ThemeRole::Text),
        }],
        hits: vec![PanelHitSpan {
            start_col: 0,
            width: cw,
            target: HitTarget::ModalBack,
        }],
        row_target: None,
        caret_col: None,
    });

    if let (Some(exp), Some(end_idx), Some(ack_idx)) = (
        &snapshot.config.auto_exposure,
        auto_scopes_end_idx,
        ack_placeholder_idx,
    ) {
        let rect = compute_desktop_panel_rect(frame_area, rows.len(), None);
        let view_h = usize::from(rect.height.saturating_sub(2));
        let max_scroll = rows.len().saturating_sub(view_h);
        let scroll = modal.scroll.min(max_scroll);
        let visible_end = (scroll + view_h).min(rows.len());
        let visible_now = visible_end > end_idx;
        let in_flight = overlay.in_flight.is_some_and(|t| {
            t.is_key_in_flight(&InFlightActionKey::AcknowledgeAutoExposure {
                exposure_id: exp.exposure_id,
            })
        });
        let can_ack = (nt.seen_auto_scopes_end || visible_now)
            && nt.seen_exposure_id == Some(exp.exposure_id)
            && !in_flight;

        let ack_key = format_primary_key(keymap, KeyAction::Acknowledge);
        let ack_lbl = format!("[ {ack_key} Acknowledge ]");
        let aw = theme.display_width(&ack_lbl);
        rows[ack_idx] = PanelRow::Runs {
            runs: vec![StyledRun {
                text: ack_lbl,
                style: if can_ack {
                    theme.bold(ThemeRole::NeedsYou)
                } else {
                    theme.style(ThemeRole::Quiet)
                },
            }],
            hits: if can_ack {
                vec![PanelHitSpan {
                    start_col: 0,
                    width: aw,
                    target: HitTarget::NoticeAcknowledge {
                        exposure_id: exp.exposure_id,
                    },
                }]
            } else {
                Vec::new()
            },
            row_target: None,
            caret_col: None,
        };
        if !can_ack && !in_flight {
            rows.insert(
                ack_idx,
                PanelRow::single(
                    "Scroll through the full list before acknowledging.".to_owned(),
                    theme.style(ThemeRole::Quiet),
                ),
            );
        }
    }

    render_desktop_panel(
        buf,
        frame_area,
        "Notices",
        if has_auto {
            ThemeRole::NeedsYou
        } else {
            ThemeRole::Text
        },
        false,
        &rows,
        modal.scroll,
        None,
        auto_scopes_end_idx,
        theme,
        hit_map,
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_phone_notices_sheet(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    nt: &NoticesModalState,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let g = theme.glyphs();
    let prose_w = usize::from(area.width.saturating_sub(4));

    let mut blocks = Vec::new();
    let mut auto_scopes_end_block = None;
    let has_auto = snapshot.config.auto_exposure.is_some();

    if let Some(exp) = &snapshot.config.auto_exposure {
        blocks.push(PhoneSheetBlock::single_prose(
            format!("Needs you {} Auto enabled", g.mid_dot),
            theme.bold(ThemeRole::NeedsYou),
        ));
        blocks.push(PhoneSheetBlock::single_prose(
            "No prompt to approve or merge.".to_owned(),
            theme.style(ThemeRole::Text),
        ));
        for team in &exp.newly_exposed_teams {
            push_phone_prefixed_wrapped_blocks(
                &mut blocks,
                "Team: ",
                "  ",
                team,
                prose_w,
                theme.bold(ThemeRole::NeedsYou),
                theme,
            );
        }
        for repo in &exp.newly_exposed_repos {
            push_phone_prefixed_wrapped_blocks(
                &mut blocks,
                "Repo: ",
                "  ",
                repo,
                prose_w,
                theme.style(ThemeRole::Text),
                theme,
            );
        }
        let end_idx = blocks.len().saturating_sub(1);
        auto_scopes_end_block = Some(end_idx);

        // Placeholder button patched once full block heights and page plan are known.
        blocks.push(PhoneSheetBlock::Button {
            label: "Acknowledge".to_owned(),
            role: ThemeRole::Quiet,
            bold: false,
            target: None,
        });
    }

    if let Some(err) = &snapshot.config.reload_error {
        if !blocks.is_empty() {
            blocks.push(PhoneSheetBlock::Rule);
        }
        push_phone_wrapped_multiline(
            &mut blocks,
            &format!(
                "Config error line {}: {}",
                err.line,
                clean_single_line(&err.message)
            ),
            prose_w,
            theme.style(ThemeRole::Bad),
            false,
            false,
            theme,
        );
        if let Some(sug) = &err.suggestion {
            push_phone_wrapped_multiline(
                &mut blocks,
                &clean_single_line(sug),
                prose_w,
                theme.style(ThemeRole::Quiet),
                false,
                false,
                theme,
            );
        }
    }

    if snapshot.refresh.signed_out {
        if !blocks.is_empty() {
            blocks.push(PhoneSheetBlock::Rule);
        }
        push_phone_wrapped_multiline(
            &mut blocks,
            "Signed out. Run gh auth login, then refresh.",
            prose_w,
            theme.style(ThemeRole::Bad),
            false,
            false,
            theme,
        );
    }

    if let Some(since) = snapshot.refresh.offline_since {
        if !blocks.is_empty() {
            blocks.push(PhoneSheetBlock::Rule);
        }
        let hhmm = format_local_hhmm(since, ctx.time_zone);
        let msg = if snapshot.refresh.has_cache {
            format!("Offline since {hhmm}. Showing saved PRs. Refresh to retry.")
        } else {
            format!("Offline since {hhmm}. No saved PRs. Refresh when online.")
        };
        push_phone_wrapped_multiline(
            &mut blocks,
            &msg,
            prose_w,
            theme.style(ThemeRole::Text),
            false,
            false,
            theme,
        );
    }

    if snapshot.report.reminder_due {
        if !blocks.is_empty() {
            blocks.push(PhoneSheetBlock::Rule);
        }
        blocks.push(PhoneSheetBlock::single_prose(
            "Time to draft your weekly report.".to_owned(),
            theme.style(ThemeRole::Text),
        ));
    }

    if let Some(fb) = &nt.full_feedback_text {
        if !blocks.is_empty() {
            blocks.push(PhoneSheetBlock::Rule);
        }
        push_phone_wrapped_multiline(
            &mut blocks,
            &clean_single_line(fb),
            prose_w,
            theme.style(ThemeRole::Text),
            false,
            false,
            theme,
        );
    }

    if blocks.is_empty() {
        blocks.push(PhoneSheetBlock::single_prose(
            "No active notices.".to_owned(),
            theme.style(ThemeRole::Quiet),
        ));
    }

    if let (Some(exp), Some(end_idx)) = (&snapshot.config.auto_exposure, auto_scopes_end_block) {
        let view_h = usize::from(area.height.saturating_sub(3));
        let all_heights: Vec<usize> = blocks.iter().map(PhoneSheetBlock::height).collect();
        let total_h: usize = all_heights.iter().sum();
        let auto_reached_now = if total_h <= view_h {
            true
        } else {
            let plan = resolve_phone_detail_pages(&all_heights, view_h, modal.scroll);
            plan.end_block > end_idx
        };
        let in_flight = overlay.in_flight.is_some_and(|t| {
            t.is_key_in_flight(&InFlightActionKey::AcknowledgeAutoExposure {
                exposure_id: exp.exposure_id,
            })
        });
        let can_ack = (nt.seen_auto_scopes_end || auto_reached_now)
            && nt.seen_exposure_id == Some(exp.exposure_id)
            && !in_flight;
        if let Some(PhoneSheetBlock::Button {
            role, bold, target, ..
        }) = blocks.get_mut(end_idx + 1)
        {
            *role = if can_ack {
                ThemeRole::NeedsYou
            } else {
                ThemeRole::Quiet
            };
            *bold = can_ack;
            *target = can_ack.then_some(HitTarget::NoticeAcknowledge {
                exposure_id: exp.exposure_id,
            });
        }
    }

    render_phone_sheet(
        buf,
        area,
        "Notices",
        if has_auto {
            ThemeRole::NeedsYou
        } else {
            ThemeRole::Text
        },
        None,
        &blocks,
        &[],
        modal.scroll,
        auto_scopes_end_block,
        overlay.feedback_message,
        theme,
        hit_map,
    )
}

// ---------------------------------------------------------------------------
// 9. Phone Menu sheet (100% keyboard-free thumb loop)
// ---------------------------------------------------------------------------

const fn has_any_notice(snapshot: &DashboardSnapshot) -> bool {
    snapshot.config.auto_exposure.is_some()
        || snapshot.config.reload_error.is_some()
        || snapshot.refresh.signed_out
        || snapshot.refresh.offline_since.is_some()
        || snapshot.refresh.rate_limited
        || snapshot.report.reminder_due
}

fn render_phone_menu(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &DashboardSnapshot,
    ctx: &ViewContext<'_>,
    overlay: &OverlayContext<'_>,
    modal: &ModalFrame,
    hit_map: &mut HitMap,
) -> ModalRenderOutput {
    let theme = ctx.theme;
    let done_label = if ctx.done_today_expanded {
        "Show five merged PRs"
    } else {
        "Show all merged PRs"
    };

    let mut blocks = vec![
        PhoneSheetBlock::Button {
            label: "Find".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::PhoneMenuItem {
                action: PhoneMenuAction::Find,
            }),
        },
        PhoneSheetBlock::Button {
            label: "Week".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::PhoneMenuItem {
                action: PhoneMenuAction::Week,
            }),
        },
        PhoneSheetBlock::Button {
            label: "Help".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::PhoneMenuItem {
                action: PhoneMenuAction::Help,
            }),
        },
        PhoneSheetBlock::Button {
            label: "Refresh".to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::PhoneMenuItem {
                action: PhoneMenuAction::Refresh,
            }),
        },
        PhoneSheetBlock::Button {
            label: done_label.to_owned(),
            role: ThemeRole::Text,
            bold: false,
            target: Some(HitTarget::PhoneMenuItem {
                action: PhoneMenuAction::ToggleDoneToday,
            }),
        },
    ];

    if has_any_notice(snapshot) {
        blocks.push(PhoneSheetBlock::Button {
            label: "Notices".to_owned(),
            role: if snapshot.config.auto_exposure.is_some() {
                ThemeRole::NeedsYou
            } else {
                ThemeRole::Text
            },
            bold: snapshot.config.auto_exposure.is_some(),
            target: Some(HitTarget::PhoneMenuItem {
                action: PhoneMenuAction::Notices,
            }),
        });
    }

    blocks.push(PhoneSheetBlock::Button {
        label: "Quit".to_owned(),
        role: ThemeRole::Quiet,
        bold: false,
        target: Some(HitTarget::PhoneMenuItem {
            action: PhoneMenuAction::Quit,
        }),
    });

    render_phone_sheet(
        buf,
        area,
        "Menu",
        ThemeRole::Text,
        None,
        &blocks,
        &[],
        modal.scroll,
        None,
        overlay.feedback_message,
        theme,
        hit_map,
    )
}

// Week surface rendering lives in `crate::week_view::render_week_view`.
