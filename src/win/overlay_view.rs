//! Direct2D layout & rendering for the Milestone 5 Dynamic Island Overlay Bar.
//!
//! Draws a crisp, transparent-background top-center floating pill:
//! * Morphs from a `4x4` RGB dot into the expanded pill (iOS spring open / collapse close in `overlay_state`).
//! * Content fades in over morph progress `FADE_START -> 1.0`.
//! * Top status strip: `Date • Time (12h/24h)` + session badge (`Idle` / live `HH:MM:SS` / 60 s frozen).
//! * Horizontal strip of circular `60x60` game icons (`0.56` unfocused alpha, `1.0` focused + `3.5px`
//!   RGB ring + glowing cyan playtime pill + pulsing `LIVE` badge).
//! * Right vertical action column (`OSD: ON/OFF`, `Exit Tools`, `Force Kill`), hidden when empty.
//! * Stacked `38px` confirmation cards (`Quit <Game>?` / `Switch to <Game>?`, danger top, Cancel bottom).

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LAYER_OPTIONS1_NONE,
    D2D1_LAYER_PARAMETERS1, D2D1_ROUNDED_RECT, ID2D1Bitmap,
};

use tbar::model::Game;
use tbar::overlay_state::{ActionColumn, ActionPill, ConfirmCard, MorphState, OverlayFocus, OverlayZone, SessionBadge};
use tbar::ui_logic::{self, Rect4};

use super::gfx::{pt, r4, rect, rgba, Fonts, Surface};

const WHITE: u32 = 0xffffff;
const MUTED: u32 = 0x8fa3c0;
const SKY_TEXT: u32 = 0x7dd3fc;
const GREEN: u32 = 0x4ade80;
const RED: u32 = 0xf87171;
const GLASS: u32 = 0x0b0f18;

pub const ICON_D: f32 = 60.0;
pub const ICON_GAP: f32 = 16.0;
pub const PILL_PAD_X: f32 = 22.0;
pub const PILL_PAD_TOP: f32 = 14.0;
pub const STATUS_H: f32 = 24.0;
pub const CONTENT_GAP: f32 = 12.0;
pub const STRIP_H: f32 = ICON_D + 26.0; // icon + glowing playtime pill underneath
pub const ACTION_W: f32 = 124.0;
pub const ACTION_H: f32 = 28.0;
pub const ACTION_GAP: f32 = 6.0;
pub const CONFIRM_BTN_H: f32 = 38.0;
pub const CONFIRM_GAP: f32 = 8.0;
pub const PAGE0_MAX_GAMES: usize = tbar::overlay_state::PAGE0_MAX_GAMES;
pub const OVERFLOW_COLS: usize = tbar::overlay_state::OVERFLOW_COLS;
pub const MAX_OVERFLOW_ROWS: usize = 4; // fits up to 23 games total (3 on Page 0 + 20 remaining)

/// Number of games shown on the overflow page, capped to the drawn grid capacity.
pub fn overflow_count(total_games: usize) -> usize {
    total_games.saturating_sub(PAGE0_MAX_GAMES).min(MAX_OVERFLOW_ROWS * OVERFLOW_COLS)
}
pub const ARROW_W: f32 = 26.0;
pub const ARROW_GAP: f32 = 10.0;
pub const ROW_GAP: f32 = 10.0;

pub struct OverlayGame {
    pub game: Game,
    pub running: bool,
}

pub struct OverlayViewData {
    pub games: Vec<OverlayGame>,
    pub actions: ActionColumn,
    pub osd_on: bool,
    pub tools_running: bool,
    pub tools_busy: bool,
    pub wifi_enabled: Option<bool>,
    pub wifi_busy: bool,
    pub wifi_hovered: bool,
    pub badge: SessionBadge,
    pub date_text: String,
    pub time_text: String,
    pub focus: OverlayFocus,
    pub confirm: Option<ConfirmCard>,
    pub overflow_page: bool,
    pub pulse_t: f32, // 0..1 sine wave for LIVE badge pulse
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayHit {
    Wifi,
    Game(String),
    MoreArrow,
    Action(ActionPill),
    ConfirmDanger,
    ConfirmCancel,
}

pub struct OverlayLayout {
    pub pill_rect: Rect4,
    pub pill_radius: f32,
    pub wifi_rect: Option<Rect4>,
    pub game_rects: Vec<(usize, String, Rect4)>,
    pub more_arrow_rect: Option<Rect4>,
    pub action_rects: Vec<(ActionPill, Rect4)>,
    pub confirm_danger: Option<Rect4>,
    pub confirm_cancel: Option<Rect4>,
    pub interactive: bool,
}

impl OverlayLayout {
    pub fn hit_pill(&self, x: f32, y: f32) -> bool {
        inside(self.pill_rect, x, y)
    }

    pub fn hit_at(&self, x: f32, y: f32) -> Option<OverlayHit> {
        if let Some(r) = self.confirm_danger {
            if inside(r, x, y) {
                return Some(OverlayHit::ConfirmDanger);
            }
        }
        if let Some(r) = self.confirm_cancel {
            if inside(r, x, y) {
                return Some(OverlayHit::ConfirmCancel);
            }
        }
        if self.confirm_danger.is_some() {
            return None;
        }
        if self.interactive {
            if let Some(wr) = self.wifi_rect {
            if inside(wr, x, y) {
                return Some(OverlayHit::Wifi);
            }
            }
        }
        for (_idx, id, r) in &self.game_rects {
            if inside(*r, x, y) {
                return Some(OverlayHit::Game(id.clone()));
            }
        }
        if let Some(ar) = self.more_arrow_rect {
            if inside(ar, x, y) {
                return Some(OverlayHit::MoreArrow);
            }
        }
        for (ap, r) in &self.action_rects {
            if inside(*r, x, y) {
                return Some(OverlayHit::Action(*ap));
            }
        }
        None
    }
}

fn inside(r: Rect4, x: f32, y: f32) -> bool {
    x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3]
}

/// Width of the main Page 0 pill when showing 3 icons + overflow arrow + action column.
fn page0_full_width() -> f32 {
    let strip_w = PAGE0_MAX_GAMES as f32 * ICON_D + (PAGE0_MAX_GAMES - 1) as f32 * ICON_GAP;
    PILL_PAD_X * 2.0 + strip_w + ARROW_GAP + ARROW_W + 18.0 + ACTION_W
}

/// Target expanded pill dimensions (DIPs).
pub fn target_pill_size(data: &OverlayViewData) -> (f32, f32) {
    if data.overflow_page && data.confirm.is_none() {
        let rem = data.games.len().saturating_sub(PAGE0_MAX_GAMES);
        let rows = ((rem + OVERFLOW_COLS - 1) / OVERFLOW_COLS).clamp(1, MAX_OVERFLOW_ROWS);
        let grid_min_w = PILL_PAD_X * 2.0 + OVERFLOW_COLS as f32 * ICON_D + (OVERFLOW_COLS - 1) as f32 * ICON_GAP;
        let w = page0_full_width().max(grid_min_w);
        let body_h = rows as f32 * STRIP_H + (rows.saturating_sub(1)) as f32 * ROW_GAP;
        let h = PILL_PAD_TOP + STATUS_H + CONTENT_GAP + body_h + 14.0;
        return (w, h);
    }

    let shown_games = data.games.len().min(PAGE0_MAX_GAMES).max(1);
    let has_more = data.games.len() > PAGE0_MAX_GAMES;
    let strip_w = shown_games as f32 * ICON_D + (shown_games.saturating_sub(1)) as f32 * ICON_GAP;
    let arrow_w = if has_more { ARROW_GAP + ARROW_W } else { 0.0 };
    let actions_w = if data.actions.is_empty() { 0.0 } else { 18.0 + ACTION_W };
    let min_w = if data.confirm.is_some() { 356.0 } else { 348.0 };
    let w = (PILL_PAD_X * 2.0 + strip_w + arrow_w + actions_w).max(min_w);

    let action_col_h = if data.actions.is_empty() {
        0.0
    } else {
        let n = data.actions.pills.len() as f32;
        n * ACTION_H + (n - 1.0).max(0.0) * ACTION_GAP
    };
    let body_h = if data.confirm.is_some() {
        26.0 + CONFIRM_BTN_H * 2.0 + CONFIRM_GAP
    } else {
        STRIP_H.max(action_col_h)
    };
    let h = PILL_PAD_TOP + STATUS_H + CONTENT_GAP + body_h + 14.0;
    (w, h)
}

/// Maximum window canvas size needed for the overlay (fits Page 0 + up to `MAX_OVERFLOW_ROWS` overflow rows + spring margin).
pub fn max_canvas_size() -> (f32, f32) {
    let w = page0_full_width() + 64.0;
    let action_col_h = 4.0 * ACTION_H + 3.0 * ACTION_GAP;
    let overflow_h = MAX_OVERFLOW_ROWS as f32 * STRIP_H + (MAX_OVERFLOW_ROWS - 1) as f32 * ROW_GAP;
    let confirm_h = 26.0 + CONFIRM_BTN_H * 2.0 + CONFIRM_GAP;
    let h = PILL_PAD_TOP + STATUS_H + CONTENT_GAP + STRIP_H.max(action_col_h).max(overflow_h).max(confirm_h) + 52.0;
    (w.ceil(), h.ceil())
}

pub fn build_layout(canvas_w: f32, data: &OverlayViewData, morph: &MorphState, sample: &tbar::overlay_state::MorphSample) -> OverlayLayout {
    let (tw, th) = target_pill_size(data);
    let target_r = 26.0;
    let (pw, ph, pr) = sample.pill_dims(tw, th, target_r);
    let px = (canvas_w - pw) * 0.5;
    let py = 6.0; // small top breathing margin inside transparent canvas
    let pill_rect = [px, py, px + pw, py + ph];

    // Expanded geometry (used for hit-testing & content inside the fade layer).
    let ex = (canvas_w - tw) * 0.5;
    let ey = py;
    let body_y = ey + PILL_PAD_TOP + STATUS_H + CONTENT_GAP;

    let mut game_rects = Vec::new();
    let mut more_arrow_rect = None;
    let mut action_rects = Vec::new();
    let mut confirm_danger = None;
    let mut confirm_cancel = None;

    // Only expose interactive hit rects once the pill content is substantially open.
    let interactive = morph.phase() == tbar::overlay_state::MorphPhase::Open || sample.content_alpha >= 0.5;
    let status_y = ey + PILL_PAD_TOP;
    let wifi_w = 34.0;
    let wifi_cx = ex + tw * 0.5;
    let wifi_rect = Some([wifi_cx - wifi_w * 0.5, status_y, wifi_cx + wifi_w * 0.5, status_y + STATUS_H]);

    if interactive {
        if data.confirm.is_some() {
            let bx = ex + PILL_PAD_X;
            let bw = tw - PILL_PAD_X * 2.0;
            let top_y = body_y + 26.0;
            confirm_danger = Some([bx, top_y, bx + bw, top_y + CONFIRM_BTN_H]);
            confirm_cancel = Some([bx, top_y + CONFIRM_BTN_H + CONFIRM_GAP, bx + bw, top_y + CONFIRM_BTN_H * 2.0 + CONFIRM_GAP]);
        } else if data.overflow_page {
            // Overflow page: remaining games (index 3..) wrapped into rows of 5 icons, no actions.
            let base_idx = PAGE0_MAX_GAMES.min(data.games.len());
            let rem = &data.games[base_idx..];
            let inner_w = tw - PILL_PAD_X * 2.0;
            for (row_idx, chunk) in rem.chunks(OVERFLOW_COLS).take(MAX_OVERFLOW_ROWS).enumerate() {
                let cnt = chunk.len();
                let row_w = cnt as f32 * ICON_D + cnt.saturating_sub(1) as f32 * ICON_GAP;
                let row_x = ex + PILL_PAD_X + ((inner_w - row_w) * 0.5).max(0.0);
                let row_y = body_y + row_idx as f32 * (STRIP_H + ROW_GAP);
                for (col_idx, og) in chunk.iter().enumerate() {
                    let x = row_x + col_idx as f32 * (ICON_D + ICON_GAP);
                    let idx = base_idx + row_idx * OVERFLOW_COLS + col_idx;
                    game_rects.push((idx, og.game.id.clone(), [x, row_y, x + ICON_D, row_y + ICON_D]));
                }
            }
        } else {
            // Page 0: up to 3 game icons + optional '>' overflow arrow + right action column.
            let visible_count = data.games.len().min(PAGE0_MAX_GAMES);
            let has_more = data.games.len() > PAGE0_MAX_GAMES;
            let arrow_space = if has_more { ARROW_GAP + ARROW_W } else { 0.0 };
            let actions_space = if data.actions.is_empty() { 0.0 } else { 18.0 + ACTION_W };
            let strip_area_w = tw - PILL_PAD_X * 2.0 - actions_space;
            let actual_strip_w = if visible_count == 0 {
                0.0
            } else {
                visible_count as f32 * ICON_D + (visible_count - 1) as f32 * ICON_GAP
            };
            let group_w = actual_strip_w + arrow_space;
            let start_x = ex + PILL_PAD_X + ((strip_area_w - group_w) * 0.5).max(0.0);
            for gi in 0..visible_count {
                let x = start_x + gi as f32 * (ICON_D + ICON_GAP);
                let r = [x, body_y, x + ICON_D, body_y + ICON_D];
                game_rects.push((gi, data.games[gi].game.id.clone(), r));
            }
            if has_more {
                let ax = start_x + actual_strip_w + ARROW_GAP;
                let ah = 40.0;
                let ay = body_y + (ICON_D - ah) * 0.5;
                more_arrow_rect = Some([ax, ay, ax + ARROW_W, ay + ah]);
            }
            if !data.actions.is_empty() {
                let ax = ex + tw - PILL_PAD_X - ACTION_W;
                let n = data.actions.pills.len() as f32;
                let col_h = n * ACTION_H + (n - 1.0).max(0.0) * ACTION_GAP;
                let ay0 = body_y + ((STRIP_H - col_h) * 0.5).max(0.0);
                for (i, ap) in data.actions.pills.iter().enumerate() {
                    let y = ay0 + i as f32 * (ACTION_H + ACTION_GAP);
                    action_rects.push((*ap, [ax, y, ax + ACTION_W, y + ACTION_H]));
                }
            }
        }
    }

    OverlayLayout { pill_rect, pill_radius: pr, wifi_rect, game_rects, more_arrow_rect, action_rects, confirm_danger, confirm_cancel, interactive }
}

pub fn draw(
    surf: &Surface,
    fonts: &Fonts,
    data: &OverlayViewData,
    morph: &MorphState,
    canvas_w: f32,
    icon_for: &dyn Fn(&str) -> Option<ID2D1Bitmap>,
) -> OverlayLayout {
    let sample = morph.sample();
    let layout = build_layout(canvas_w, data, morph, &sample);

    unsafe {
        surf.ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        surf.ctx.Clear(Some(&rgba(0x000000, 0.0)));
    }

    // Collapsed dot / morphing pill shell
    let pr = r4(layout.pill_rect[0], layout.pill_rect[1], layout.pill_rect[2], layout.pill_rect[3]);
    if sample.eased < 0.08 {
        // Pure 4px RGB Dynamic Island dot
        let cx = (pr.left + pr.right) * 0.5;
        let cy = (pr.top + pr.bottom) * 0.5;
        let rad = ((pr.right - pr.left) * 0.5).max(2.0);
        surf.fill_rgb_circle(cx, cy, rad);
        return layout;
    }

    // Multi-layered soft iOS Dynamic Island shadow + pure black glass pill shell
    let shadow_a = sample.eased;
    let s3 = r4(pr.left - 8.0, pr.top + 3.0, pr.right + 8.0, pr.bottom + 14.0);
    let s2 = r4(pr.left - 4.0, pr.top + 1.0, pr.right + 4.0, pr.bottom + 7.5);
    let s1 = r4(pr.left - 1.5, pr.top - 0.5, pr.right + 1.5, pr.bottom + 3.0);
    surf.fill_rrect(s3, layout.pill_radius + 8.0, rgba(0x000000, 0.14 * shadow_a));
    surf.fill_rrect(s2, layout.pill_radius + 4.0, rgba(0x000000, 0.22 * shadow_a));
    surf.fill_rrect(s1, layout.pill_radius + 1.5, rgba(0x000000, 0.34 * shadow_a));
    surf.fill_rrect(pr, layout.pill_radius, rgba(GLASS, 0.96));
    surf.stroke_rrect(pr, layout.pill_radius, rgba(0xffffff, 0.16), 1.0);

    // Inner top specular rim highlight (gives the pill crisp glass depth like iOS)
    let rim_w = ((pr.right - pr.left) - layout.pill_radius * 1.4).max(0.0);
    if rim_w > 8.0 {
        let rx = (pr.left + pr.right - rim_w) * 0.5;
        surf.fill_rrect(rect(rx, pr.top + 1.2, rx + rim_w, pr.top + 2.2), 0.5, rgba(0xffffff, 0.14 * shadow_a));
    }

    // Subtle RGB accent hairline centered on top rim
    let hairline_w = ((pr.right - pr.left) * 0.34).min(180.0);
    let hx = (pr.left + pr.right - hairline_w) * 0.5;
    unsafe {
        surf.rgb.SetStartPoint(pt(hx, pr.top + 1.0));
        surf.rgb.SetEndPoint(pt(hx + hairline_w, pr.top + 1.0));
        surf.ctx.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT { rect: rect(hx, pr.top + 0.6, hx + hairline_w, pr.top + 2.6), radiusX: 1.0, radiusY: 1.0 },
            &surf.rgb,
        );
    }

    // Content fades & zooms smoothly (0.88 -> 1.0) inside the morphing pill like iOS Dynamic Island
    if sample.content_alpha <= 0.004 {
        return layout;
    }

    let (tw, th) = target_pill_size(data);
    let ex = (canvas_w - tw) * 0.5;
    let ey = layout.pill_rect[1];
    let pcx = ex + tw * 0.5;
    let pcy = ey + th * 0.5;
    let sc = sample.content_scale;
    let scale_xform = windows_numerics::Matrix3x2 {
        M11: sc,
        M12: 0.0,
        M21: 0.0,
        M22: sc,
        M31: pcx * (1.0 - sc),
        M32: pcy * (1.0 - sc),
    };

    let needs_layer = (sample.content_alpha - 1.0).abs() >= 0.001 || (sc - 1.0).abs() >= 0.001;
    if needs_layer {
        unsafe {
            let lp = D2D1_LAYER_PARAMETERS1 {
                contentBounds: rect(ex, ey, ex + tw, ey + th),
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: windows_numerics::Matrix3x2::identity(),
                opacity: sample.content_alpha,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            surf.ctx.SetTransform(&scale_xform);
            surf.ctx.PushLayer(&lp, None);
        }
    }

    // 1. Status strip: Date • Time (left)  |  Wi-Fi toggle (middle top)  |  Session badge (right)
    let status_y = ey + PILL_PAD_TOP;
    let dt_text = format!("{}  •  {}", data.date_text, data.time_text);
    let left_max = layout.wifi_rect.map(|wr| wr[0] - 8.0).unwrap_or(ex + tw - 140.0);
    surf.text(&dt_text, &fonts.small, rect(ex + PILL_PAD_X, status_y, left_max, status_y + STATUS_H), rgba(MUTED, 1.0));

    if let Some(wr) = layout.wifi_rect {
        let focused = data.focus.zone == OverlayZone::Wifi;
        let alpha = if data.wifi_busy { 0.45 } else { 1.0 };
        let (hex, slashed, bg_a) = match data.wifi_enabled {
            Some(true) => (GREEN, false, if focused || data.wifi_hovered { 0.30 } else { 0.18 }),
            Some(false) => (RED, true, if focused || data.wifi_hovered { 0.30 } else { 0.18 }),
            None => (MUTED, false, if focused || data.wifi_hovered { 0.20 } else { 0.08 }),
        };
        let fg = rgba(hex, alpha);
        let bg = rgba(hex, bg_a * alpha);
        let r = r4(wr[0], wr[1] + 1.0, wr[2], wr[3] - 1.0);
        surf.fill_rrect(r, 11.0, bg);
        if focused {
            surf.stroke_card_rgb([wr[0], wr[1] + 1.0, wr[2], wr[3] - 1.0], 11.0, 2.0);
        } else {
            surf.stroke_rrect(r, 11.0, rgba(hex, if data.wifi_hovered { 0.9 } else { 0.55 }), 1.0);
        }
        draw_wifi_icon(surf, (wr[0] + wr[2]) * 0.5, (wr[1] + wr[3]) * 0.5 + 3.8, fg, slashed);
    }

    let (badge_txt, badge_fg, badge_bg) = match data.badge {
        SessionBadge::Idle => ("Idle".to_string(), rgba(MUTED, 0.95), rgba(0xffffff, 0.07)),
        SessionBadge::Live { secs } => (format!("● {}", ui_logic::format_session(secs)), rgba(GREEN, 1.0), rgba(GREEN, 0.14)),
        SessionBadge::Frozen { secs } => (ui_logic::format_session(secs), rgba(SKY_TEXT, 1.0), rgba(0x38bdf8, 0.16)),
    };
    let bw = if matches!(data.badge, SessionBadge::Idle) { 58.0 } else { 94.0 };
    let br = rect(ex + tw - PILL_PAD_X - bw, status_y + 1.0, ex + tw - PILL_PAD_X, status_y + STATUS_H - 1.0);
    surf.fill_rrect(br, 11.0, badge_bg);
    surf.stroke_rrect(br, 11.0, badge_fg, 0.9);
    surf.text(&badge_txt, &fonts.small_center, br, badge_fg);

    // 2. Confirmation overlay cards OR normal two-zone strip + actions
    if let Some(confirm) = &data.confirm {
        let body_y = status_y + STATUS_H + CONTENT_GAP;
        surf.text(
            &confirm.title(),
            &fonts.body_bold,
            rect(ex + PILL_PAD_X, body_y, ex + tw - PILL_PAD_X, body_y + 22.0),
            rgba(WHITE, 1.0),
        );
        if let Some(dr) = layout.confirm_danger {
            let foc = confirm.is_danger_focused();
            let d = r4(dr[0], dr[1], dr[2], dr[3]);
            surf.fill_rrect(d, 19.0, rgba(RED, if foc { 0.30 } else { 0.16 }));
            if foc {
                surf.stroke_card_rgb(dr, 19.0, 2.2);
            } else {
                surf.stroke_rrect(d, 19.0, rgba(RED, 0.55), 1.0);
            }
            surf.text(confirm.danger_label(), &fonts.btn, d, rgba(if foc { WHITE } else { RED }, 1.0));
        }
        if let Some(cr) = layout.confirm_cancel {
            let foc = !confirm.is_danger_focused();
            let c = r4(cr[0], cr[1], cr[2], cr[3]);
            surf.fill_rrect(c, 19.0, rgba(WHITE, if foc { 0.16 } else { 0.08 }));
            if foc {
                surf.stroke_card_rgb(cr, 19.0, 2.2);
            } else {
                surf.stroke_rrect(c, 19.0, rgba(WHITE, 0.22), 1.0);
            }
            surf.text("Cancel", &fonts.btn, c, rgba(WHITE, 1.0));
        }
    } else {
        // Horizontal circular game icon strip
        if data.games.is_empty() {
            let body_y = status_y + STATUS_H + CONTENT_GAP;
            surf.text(
                "No games yet — add games in T-BAR Launcher",
                &fonts.small,
                rect(ex + PILL_PAD_X, body_y, ex + tw - PILL_PAD_X, body_y + ICON_D),
                rgba(MUTED, 0.9),
            );
        } else {
            for (idx, _id, r) in &layout.game_rects {
                let idx = *idx;
                let Some(og) = data.games.get(idx) else { continue };
                let focused_idx = if data.overflow_page {
                    PAGE0_MAX_GAMES + data.focus.game_idx
                } else {
                    data.focus.game_idx
                };
                let focused = data.focus.zone == OverlayZone::Games && focused_idx == idx;
                let alpha = if focused { 1.0 } else { 0.56 };
                let cx = (r[0] + r[2]) * 0.5;
                let cy = (r[1] + r[3]) * 0.5;
                let rad = ICON_D * 0.5;

                // Icon circle (bitmap or deterministic letter tile)
                if let Some(bmp) = icon_for(&og.game.id) {
                    let dest = r4(r[0], r[1], r[2], r[3]);
                    unsafe {
                        surf.ctx.DrawBitmap(
                            &bmp,
                            Some(&dest as *const D2D_RECT_F),
                            alpha,
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            None,
                            None,
                        );
                    }
                } else {
                    let (cr, cg, cb) = ui_logic::letter_color(&og.game.name);
                    let col = D2D1_COLOR_F { r: cr as f32 / 255.0, g: cg as f32 / 255.0, b: cb as f32 / 255.0, a: 0.92 * alpha };
                    surf.fill_circle(cx, cy, rad, col);
                    let letter = ui_logic::initial_letter(&og.game.name);
                    surf.text(&letter, &fonts.icon_letter, r4(r[0], r[1], r[2], r[3]), rgba(WHITE, alpha));
                }

                // Focused 3.5px RGB ring + glowing cyan playtime pill
                if focused {
                    unsafe {
                        surf.rgb_card.SetStartPoint(pt(r[0], r[1]));
                        surf.rgb_card.SetEndPoint(pt(r[2], r[3]));
                        surf.ctx.DrawEllipse(
                            &D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rad + 2.0, radiusY: rad + 2.0 },
                            &surf.rgb_card,
                            3.5,
                            None,
                        );
                    }
                    let pt_txt = ui_logic::format_hours(og.game.playtime_seconds);
                    let pr_w = (pt_txt.len() as f32 * 7.2 + 16.0).max(40.0);
                    let pill_r = rect(cx - pr_w * 0.5, r[3] + 6.0, cx + pr_w * 0.5, r[3] + 24.0);
                    // Subtle cyan glow halo
                    surf.fill_rrect(rect(pill_r.left - 2.0, pill_r.top - 1.5, pill_r.right + 2.0, pill_r.bottom + 1.5), 10.5, rgba(0x38bdf8, 0.22));
                    surf.fill_rrect(pill_r, 9.0, rgba(0x0ea5e9, 0.28));
                    surf.stroke_rrect(pill_r, 9.0, rgba(SKY_TEXT, 0.85), 1.0);
                    surf.text(&pt_txt, &fonts.small_center, pill_r, rgba(SKY_TEXT, 1.0));
                } else {
                    // Subtle ring on unfocused icon
                    unsafe {
                        surf.solid.SetColor(&rgba(WHITE, 0.14));
                        surf.ctx.DrawEllipse(
                            &D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rad, radiusY: rad },
                            &surf.solid,
                            1.0,
                            None,
                        );
                    }
                }

                // Pulsing LIVE badge on the running game
                if og.running {
                    let pulse_a = 0.65 + 0.35 * data.pulse_t;
                    let badge = rect(cx - 19.0, r[1] - 6.0, cx + 19.0, r[1] + 9.0);
                    surf.fill_rrect(badge, 7.5, rgba(0x052e16, 0.92));
                    surf.stroke_rrect(badge, 7.5, rgba(GREEN, pulse_a), 1.1);
                    surf.text("LIVE", &fonts.small_center, badge, rgba(GREEN, pulse_a));
                }
            }
        }

        // Overflow arrow pill (`>`) between the 3rd game icon and the right action column.
        if let Some(ar) = layout.more_arrow_rect {
            let focused = data.focus.zone == OverlayZone::MoreArrow;
            let rr = r4(ar[0], ar[1], ar[2], ar[3]);
            surf.fill_rrect(rr, 13.0, rgba(WHITE, if focused { 0.22 } else { 0.09 }));
            if focused {
                surf.stroke_card_rgb(ar, 13.0, 2.0);
            } else {
                surf.stroke_rrect(rr, 13.0, rgba(WHITE, 0.26), 1.0);
            }
            let cx = (ar[0] + ar[2]) * 0.5;
            let cy = (ar[1] + ar[3]) * 0.5;
            unsafe {
                surf.solid.SetColor(&rgba(if focused { WHITE } else { MUTED }, 1.0));
                surf.ctx.DrawLine(pt(cx - 3.0, cy - 6.0), pt(cx + 3.5, cy), &surf.solid, 2.0, None);
                surf.ctx.DrawLine(pt(cx + 3.5, cy), pt(cx - 3.0, cy + 6.0), &surf.solid, 2.0, None);
            }
        }

        // Right vertical action column (hidden when empty or on overflow page)
        for (i, (ap, r)) in layout.action_rects.iter().enumerate() {
            let focused = data.focus.zone == OverlayZone::Actions && data.focus.action_idx == i;
            let dr = r4(r[0], r[1], r[2], r[3]);
            let (label, fg, bg) = match ap {
                ActionPill::Osd => {
                    if data.osd_on {
                        ("OSD: ON", GREEN, rgba(GREEN, if focused { 0.24 } else { 0.14 }))
                    } else {
                        ("OSD: OFF", MUTED, rgba(WHITE, if focused { 0.14 } else { 0.08 }))
                    }
                }
                ActionPill::RtssToggle => {
                    if data.tools_busy {
                        ("RTSS: ...", MUTED, rgba(WHITE, if focused { 0.14 } else { 0.08 }))
                    } else if data.tools_running {
                        ("RTSS: ON", GREEN, rgba(GREEN, if focused { 0.24 } else { 0.14 }))
                    } else {
                        ("RTSS: OFF", MUTED, rgba(WHITE, if focused { 0.16 } else { 0.08 }))
                    }
                }
                ActionPill::ForceKill => ("Force Kill", RED, rgba(RED, if focused { 0.28 } else { 0.16 })),
                ActionPill::AddGame => ("Add Game", SKY_TEXT, rgba(0x38bdf8, if focused { 0.28 } else { 0.16 })),
            };
            surf.fill_rrect(dr, 14.0, bg);
            if focused {
                surf.stroke_card_rgb(*r, 14.0, 2.0);
            } else {
                surf.stroke_rrect(dr, 14.0, rgba(fg, 0.38), 1.0);
            }
            surf.text(label, &fonts.card_btn, dr, rgba(fg, 1.0));
        }
    }

    if needs_layer {
        unsafe {
            surf.ctx.PopLayer();
            surf.ctx.SetTransform(&windows_numerics::Matrix3x2::identity());
        }
    }

    layout
}

/// Draw a crisp vector Wi-Fi glyph (3 curved arcs + dot, plus diagonal slash when OFF).
fn draw_wifi_icon(surf: &Surface, cx: f32, by: f32, color: D2D1_COLOR_F, slashed: bool) {
    unsafe {
        surf.solid.SetColor(&color);
        // Dot
        surf.ctx.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, by + 1.0), radiusX: 1.4, radiusY: 1.4 }, &surf.solid);
        // 3 concentric upper-quarter arcs using precomputed unit-circle points (no per-frame trig).
        const WIFI_UNIT_PTS: [(f32, f32); 9] = [
            (-0.709_792_6, -0.704_410_8),
            (-0.557_775_9, -0.829_991_6),
            (-0.384_073_1, -0.923_302_7),
            (-0.195_437_6, -0.980_716_1),
            (0.000_796_3, -0.999_999_7),
            (0.196_999_3, -0.980_403_6),
            (0.385_543_1, -0.922_689_8),
            (0.559_097_0, -0.829_102_2),
            (0.710_913_5, -0.703_279_4),
        ];
        let arcs = [4.0f32, 7.2f32, 10.4f32];
        for rad in arcs {
            let (ux0, uy0) = WIFI_UNIT_PTS[0];
            let mut px = cx + rad * ux0;
            let mut py = by + rad * uy0;
            for &(ux, uy) in &WIFI_UNIT_PTS[1..] {
                let nx = cx + rad * ux;
                let ny = by + rad * uy;
                surf.ctx.DrawLine(pt(px, py), pt(nx, ny), &surf.solid, 1.45, None);
                px = nx;
                py = ny;
            }
        }
        if slashed {
            surf.ctx.DrawLine(pt(cx - 8.0, by - 9.0), pt(cx + 8.0, by + 2.5), &surf.solid, 1.7, None);
        }
    }
}
