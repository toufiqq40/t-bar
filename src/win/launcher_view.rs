//! Main Launcher layout + Direct2D drawing.
//!
//! `build_layout` computes every button/field/card rectangle in DIPs (logical pixels).
//! Drawing uses those rectangles, and `UiLayout::focus_list` / `clickables` drive
//! keyboard, gamepad and mouse handling — so what you see is what you click.

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, ID2D1Bitmap};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;

use tbar::forms::{GameForm, ModalControl, ModalKind, SettingsControl, SettingsForm, Tab};
use tbar::model::Game;
use tbar::text_input::TextField;
use tbar::ui_logic::{self, Rect4};

use super::gfx::{rect, rgba, Fonts, Surface};

const WHITE: u32 = 0xffffff;
const SOFT: u32 = 0xe2e8f0;
const MUTED: u32 = 0x8fa3c0;
const SKY: u32 = 0x38bdf8;
const SKY_TEXT: u32 = 0x7dd3fc;
const GREEN: u32 = 0x4ade80;
const RED: u32 = 0xf87171;
const MODAL_BG: u32 = 0x121826;

pub const CARD_H: f32 = 164.0;
pub const CARD_MIN_W: f32 = 220.0;
pub const CARD_GAP: f32 = 16.0;

pub const LIB_TOP_NO_BANNER: f32 = 74.0;
pub const LIB_TOP_BANNER: f32 = 148.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    TopSound,
    TabLibrary,
    TabSettings,
    AddGame,
    CardLaunch(String),
    CardEdit(String),
    CardRemove(String),
    BannerKill,
    Modal(ModalControl),
    ConfirmCancel,
    ConfirmOk,
    Set(SettingsControl),
}

pub struct ViewCard {
    pub game: Game,
    pub running: bool,
}

pub struct ViewBanner {
    pub game_name: String,
    pub detail: String,
}

pub struct ViewData {
    pub tab: Tab,
    pub sound_on: bool,
    pub cards: Vec<ViewCard>,
    pub banner: Option<ViewBanner>,
    pub settings: SettingsForm,
    pub modal: Option<ModalKind>,
    pub focused: Option<Hit>,
    pub hovered: Option<Hit>,
    pub scroll: f32,
    pub settings_scroll: f32,
    pub modal_scroll: f32,
    pub save_msg: Option<(String, bool)>,
    pub clock_preview: String,
    pub caret_on: bool,
}

pub struct CardBox {
    pub game_id: String,
    pub name: String,
    pub playtime: String,
    pub running: bool,
    pub rect: Rect4,
    pub icon_rect: Rect4,
    pub btns: [(Hit, Rect4); 3],
}

pub struct SettingsRow {
    pub ctrl: SettingsControl,
    pub label: String,
    pub label_rect: Rect4,
    pub rect: Rect4,
}

pub struct UiLayout {
    pub w: f32,
    pub h: f32,
    pub top_pills: [(Hit, Rect4); 3],
    pub lib_header_y: f32,
    pub add_btn: Option<Rect4>,
    pub banner_panel: Option<Rect4>,
    pub banner_kill: Option<Rect4>,
    pub grid_clip: Rect4,
    pub grid_content_h: f32,
    pub grid_view_h: f32,
    pub cards: Vec<CardBox>,
    pub settings_panel: Rect4,
    pub settings_clip: Rect4,
    pub settings_rows: Vec<SettingsRow>,
    pub settings_q_rect: Rect4,
    pub slider_track: (f32, f32, f32), // (x0, x1, center_y) in screen DIPs
    pub settings_content_h: f32,
    pub settings_view_h: f32,
    pub modal_panel: Option<Rect4>,
    pub modal_clip: Rect4,
    pub modal_fields: Vec<(ModalControl, Rect4)>,
    pub modal_cancel: Option<Rect4>,
    pub modal_save: Option<Rect4>,
    pub modal_content_h: f32,
    pub modal_view_h: f32,
    pub confirm_btns: Option<(Rect4, Rect4)>, // (danger top, Cancel bottom)
    pub focus_list: Vec<(Hit, Rect4)>,
    pub clickables: Vec<(Hit, Rect4)>,
}

impl UiLayout {
    pub fn rect_of(&self, hit: &Hit) -> Option<Rect4> {
        self.focus_list
            .iter()
            .find(|(h, _)| h == hit)
            .or_else(|| self.clickables.iter().find(|(h, _)| h == hit))
            .map(|(_, r)| *r)
    }

    pub fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        for (h, r) in self.clickables.iter().rev() {
            if x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3] {
                return Some(h.clone());
            }
        }
        None
    }

}

pub fn grid_columns(avail_w: f32) -> (usize, f32) {
    let cols = (((avail_w + CARD_GAP) / (CARD_MIN_W + CARD_GAP)).floor() as usize).max(1);
    let cw = ((avail_w - (cols as f32 - 1.0) * CARD_GAP) / cols as f32).max(120.0);
    (cols, cw)
}

/// Content-relative layout of Settings rows (total content height is deterministic).
const SETTINGS_CONTENT_H: f32 = 396.0;

pub fn build_layout(w: f32, h: f32, d: &ViewData) -> UiLayout {
    if let Some(m) = &d.modal {
        return build_modal_layout(w, h, m, d.modal_scroll);
    }

    let py = 18.0;
    let ph = 34.0;
    let xr = w - 28.0;
    let sound_r = [xr - 94.0 - 10.0 - 88.0 - 10.0 - 106.0, py, xr - 94.0 - 10.0 - 88.0 - 10.0, py + ph];
    let lib_r = [xr - 94.0 - 10.0 - 88.0, py, xr - 94.0 - 10.0, py + ph];
    let set_r = [xr - 94.0, py, xr, py + ph];
    let top_pills = [(Hit::TopSound, sound_r), (Hit::TabLibrary, lib_r), (Hit::TabSettings, set_r)];

    let lib_top = if d.banner.is_some() { LIB_TOP_BANNER } else { LIB_TOP_NO_BANNER };
    let mut banner_panel = None;
    let mut banner_kill = None;
    if d.banner.is_some() {
        banner_panel = Some([28.0, lib_top - 68.0, w - 28.0, lib_top - 16.0]);
        banner_kill = Some([w - 28.0 - 146.0, lib_top - 61.0, w - 28.0 - 18.0, lib_top - 27.0]);
    }

    let mut focus_list: Vec<(Hit, Rect4)> = Vec::new();
    let mut clickables: Vec<(Hit, Rect4)> = Vec::new();
    for (hit, r) in &top_pills {
        focus_list.push((hit.clone(), *r));
        clickables.push((hit.clone(), *r));
    }
    if let Some(bk) = banner_kill {
        focus_list.push((Hit::BannerKill, bk));
        clickables.push((Hit::BannerKill, bk));
    }

    let mut add_btn = None;
    let mut cards = Vec::new();
    let mut grid_clip = [28.0, lib_top + 76.0, w - 28.0, (h - 18.0).max(lib_top + 120.0)];
    let mut grid_content_h = 0.0;
    let mut grid_view_h = (grid_clip[3] - grid_clip[1]).max(40.0);

    let mut settings_panel = [28.0, lib_top + 32.0, w - 28.0, (h - 18.0).max(lib_top + 150.0)];
    let mut settings_clip = settings_panel;
    let mut settings_rows: Vec<SettingsRow> = Vec::new();
    let mut settings_q_rect = [0.0; 4];
    let mut slider_track = (0.0f32, 0.0f32, 0.0f32);
    let settings_content_h = SETTINGS_CONTENT_H;
    let mut settings_view_h = 0.0;

    match d.tab {
        Tab::Library => {
            let ar = [w - 28.0 - 138.0, lib_top - 3.0, w - 28.0, lib_top + 33.0];
            add_btn = Some(ar);
            focus_list.push((Hit::AddGame, ar));
            clickables.push((Hit::AddGame, ar));

            let grid_top = lib_top + 76.0;
            let grid_bottom = (h - 18.0).max(grid_top + 40.0);
            grid_clip = [28.0, grid_top, w - 28.0, grid_bottom];
            grid_view_h = (grid_bottom - grid_top).max(40.0);

            let avail_w = w - 56.0;
            let (cols, cw) = grid_columns(avail_w);
            let rows = if d.cards.is_empty() { 0 } else { (d.cards.len() + cols - 1) / cols };
            grid_content_h = if rows == 0 { 0.0 } else { rows as f32 * CARD_H + (rows as f32 - 1.0) * CARD_GAP };
            let scroll = ui_logic::clamp_scroll(d.scroll, grid_content_h, grid_view_h);

            for (i, vc) in d.cards.iter().enumerate() {
                let row = i / cols;
                let col = i % cols;
                let x0 = 28.0 + col as f32 * (cw + CARD_GAP);
                let y0 = grid_top + row as f32 * (CARD_H + CARD_GAP) - scroll;
                let r = [x0, y0, x0 + cw, y0 + CARD_H];
                let icon_rect = [x0 + 16.0, y0 + 16.0, x0 + 72.0, y0 + 72.0];

                let by0 = y0 + CARD_H - 44.0;
                let by1 = by0 + 32.0;
                let ix = x0 + 14.0;
                let iw_total = cw - 28.0;
                let bw = ((iw_total - 16.0) / 3.0).max(20.0);
                let l_btn = [ix, by0, ix + bw, by1];
                let e_btn = [ix + bw + 8.0, by0, ix + 2.0 * bw + 8.0, by1];
                let r_end = (x0 + cw - 14.0).min(ix + 3.0 * bw + 16.0);
                let r_btn = [(r_end - bw).max(e_btn[2] + 4.0), by0, r_end, by1];
                let id = vc.game.id.clone();
                let btns = [
                    (Hit::CardLaunch(id.clone()), l_btn),
                    (Hit::CardEdit(id.clone()), e_btn),
                    (Hit::CardRemove(id.clone()), r_btn),
                ];
                for (bh, br) in &btns {
                    focus_list.push((bh.clone(), *br));
                    if br[1] >= grid_top - 0.5 && br[3] <= grid_bottom + 0.5 {
                        clickables.push((bh.clone(), *br));
                    }
                }
                cards.push(CardBox {
                    game_id: id,
                    name: vc.game.name.clone(),
                    playtime: ui_logic::format_hours(vc.game.playtime_seconds),
                    running: vc.running,
                    rect: r,
                    icon_rect,
                    btns,
                });
            }
        }
        Tab::Settings => {
            settings_panel = [28.0, lib_top + 32.0, w - 28.0, (h - 18.0).max(lib_top + 150.0)];
            settings_clip = [settings_panel[0] + 4.0, settings_panel[1] + 12.0, settings_panel[2] - 4.0, settings_panel[3] - 12.0];
            settings_view_h = (settings_clip[3] - settings_clip[1]).max(50.0);
            let scroll = ui_logic::clamp_scroll(d.settings_scroll, settings_content_h, settings_view_h);
            let sy = |c: f32| settings_clip[1] + c - scroll;
            let lx = settings_panel[0] + 26.0;
            let rx = settings_panel[2] - 26.0;

            // Side-by-side toggle rows (band 40px tall, non-overlapping).
            let toggles = [
                (SettingsControl::AutoStart, "Auto-Start with Windows", 4.0),
                (SettingsControl::Clock24h, "24-Hour Clock Format", 44.0),
                (SettingsControl::MuteSounds, "Mute Navigation Sounds", 84.0),
            ];
            for (ctrl, lbl, top) in toggles {
                let tr = [rx - 48.0, sy(top + 8.0), rx, sy(top + 32.0)];
                let lr = [lx, sy(top), lx + 200.0, sy(top + 40.0)];
                settings_rows.push(SettingsRow { ctrl, label: lbl.to_string(), label_rect: lr.clone(), rect: tr });
            }

            // Volume slider row (band top = 124, center_y = 144)
            let vtop = 124.0;
            let sl_x0 = (lx + 270.0).min(rx - 140.0);
            let sl_x1 = (rx - 66.0).max(sl_x0 + 30.0);
            let sl_cy = vtop + 20.0;
            slider_track = (sl_x0, sl_x1, sy(sl_cy));
            let vol_rect = [sl_x0 - 10.0, sy(vtop + 4.0), sl_x1 + 12.0, sy(vtop + 36.0)];
            settings_rows.push(SettingsRow {
                ctrl: SettingsControl::Volume,
                label: "UI Sound Volume".into(),
                label_rect: [lx, sy(vtop), (sl_x0 - 24.0).max(lx + 120.0), sy(vtop + 40.0)],
                rect: vol_rect,
            });

            // Afterburner (band top = 178) & RTSS (band top = 239): label above, input left, Browse right.
            for (inp_ctrl, br_ctrl, lbl, top) in [
                (SettingsControl::Afterburner, SettingsControl::AfterburnerBrowse, "MSI Afterburner Path", 178.0),
                (SettingsControl::Rtss, SettingsControl::RtssBrowse, "RTSS Path", 239.0),
            ] {
                let ir = [lx, sy(top + 21.0), (rx - 96.0).max(lx + 100.0), sy(top + 53.0)];
                let br = [rx - 86.0, sy(top + 21.0), rx, sy(top + 53.0)];
                settings_rows.push(SettingsRow {
                    ctrl: inp_ctrl,
                    label: lbl.to_string(),
                    label_rect: [lx, sy(top), rx, sy(top + 18.0)],
                    rect: ir,
                });
                settings_rows.push(SettingsRow {
                    ctrl: br_ctrl,
                    label: String::new(),
                    label_rect: [0.0; 4],
                    rect: br,
                });
            }

            // Fixed Ctrl+Q note (non-focusable)
            settings_q_rect = [lx, sy(302.0), rx, sy(334.0)];

            // Save Settings row (band top = 348)
            let sv = [lx, sy(348.0), lx + 168.0, sy(386.0)];
            settings_rows.push(SettingsRow { ctrl: SettingsControl::Save, label: String::new(), label_rect: [0.0; 4], rect: sv });

            for row in &settings_rows {
                let h = Hit::Set(row.ctrl);
                focus_list.push((h.clone(), row.rect));
                if row.rect[3] > settings_clip[1] && row.rect[1] < settings_clip[3] {
                    clickables.push((h, row.rect));
                }
            }
        }
    }

    UiLayout {
        w,
        h,
        top_pills,
        lib_header_y: lib_top,
        add_btn,
        banner_panel,
        banner_kill,
        grid_clip,
        grid_content_h,
        grid_view_h,
        cards,
        settings_panel,
        settings_clip,
        settings_rows,
        settings_q_rect,
        slider_track,
        settings_content_h,
        settings_view_h,
        modal_panel: None,
        modal_clip: [0.0; 4],
        modal_fields: Vec::new(),
        modal_cancel: None,
        modal_save: None,
        modal_content_h: 0.0,
        modal_view_h: 0.0,
        confirm_btns: None,
        focus_list,
        clickables,
    }
}

fn build_modal_layout(w: f32, h: f32, m: &ModalKind, modal_scroll: f32) -> UiLayout {
    let mut focus_list: Vec<(Hit, Rect4)> = Vec::new();
    let mut clickables: Vec<(Hit, Rect4)> = Vec::new();
    let mut modal_fields = Vec::new();
    let mut modal_cancel = None;
    let mut modal_save = None;
    let mut modal_content_h = 0.0;
    let mut modal_view_h = 0.0;
    let mut modal_clip = [0.0; 4];
    let mut confirm_btns = None;

    let panel: Rect4;
    if m.is_game_form() {
        let pw = 520.0_f32.min(w - 32.0);
        let ph = 590.0_f32.min(h - 24.0).max(230.0);
        let x0 = (w - pw) / 2.0;
        let y0 = (h - ph) / 2.0;
        panel = [x0, y0, x0 + pw, y0 + ph];
        let lx = x0 + 26.0;
        let rx = x0 + pw - 26.0;
        let vt = y0 + 62.0;
        let vb = (y0 + ph - 88.0).max(vt + 30.0);
        modal_clip = [lx - 4.0, vt, rx + 4.0, vb];
        modal_view_h = (vb - vt).max(30.0);
        modal_content_h = 7.0 * 60.0; // 420 px
        let scroll = ui_logic::clamp_scroll(modal_scroll, modal_content_h, modal_view_h);
        let brw = 86.0;
        let y_of = |row: usize| -> f32 { vt + row as f32 * 60.0 - scroll };

        let name_r = [lx, y_of(0) + 20.0, rx, y_of(0) + 52.0];
        let exe_r = [lx, y_of(1) + 20.0, rx - brw - 10.0, y_of(1) + 52.0];
        let exe_b = [rx - brw, y_of(1) + 20.0, rx, y_of(1) + 52.0];
        let logo_r = [lx, y_of(2) + 20.0, rx - brw - 10.0, y_of(2) + 52.0];
        let logo_b = [rx - brw, y_of(2) + 20.0, rx, y_of(2) + 52.0];
        let args_r = [lx, y_of(3) + 20.0, rx, y_of(3) + 52.0];
        let work_r = [lx, y_of(4) + 20.0, rx, y_of(4) + 52.0];
        let trk_r = [lx, y_of(5) + 20.0, rx - brw - 10.0, y_of(5) + 52.0];
        let trk_b = [rx - brw, y_of(5) + 20.0, rx, y_of(5) + 52.0];
        let pt_r = [lx, y_of(6) + 20.0, (lx + 140.0).min(rx), y_of(6) + 52.0];

        let by0 = y0 + ph - 50.0;
        let cancel_r = [rx - 136.0 - 12.0 - 110.0, by0, rx - 136.0 - 12.0, by0 + 36.0];
        let save_r = [rx - 136.0, by0, rx, by0 + 36.0];

        let ordered: [(ModalControl, Rect4, bool); 12] = [
            (ModalControl::Name, name_r, true),
            (ModalControl::Exe, exe_r, true),
            (ModalControl::ExeBrowse, exe_b, true),
            (ModalControl::Logo, logo_r, true),
            (ModalControl::LogoBrowse, logo_b, true),
            (ModalControl::Args, args_r, true),
            (ModalControl::WorkDir, work_r, true),
            (ModalControl::Tracked, trk_r, true),
            (ModalControl::TrackedBrowse, trk_b, true),
            (ModalControl::Playtime, pt_r, true),
            (ModalControl::Cancel, cancel_r, false),
            (ModalControl::Save, save_r, false),
        ];
        for (ctrl, r, is_f) in ordered {
            modal_fields.push((ctrl, r));
            let hit = Hit::Modal(ctrl);
            focus_list.push((hit.clone(), r));
            let ok = if is_f { r[1] >= modal_clip[1] - 0.5 && r[3] <= modal_clip[3] + 0.5 } else { true };
            if ok {
                clickables.push((hit, r));
            }
        }
        modal_cancel = Some(cancel_r);
        modal_save = Some(save_r);
    } else {
        let pw = 420.0_f32.min(w - 40.0);
        let ph = 214.0_f32.min(h - 20.0);
        let x0 = (w - pw) / 2.0;
        let y0 = (h - ph) / 2.0;
        panel = [x0, y0, x0 + pw, y0 + ph];
        let lx = x0 + 26.0;
        let rx = x0 + pw - 26.0;
        let danger = [lx, y0 + 108.0, rx, y0 + 146.0];
        let cancel = [lx, y0 + 156.0, rx, y0 + 194.0];
        confirm_btns = Some((danger, cancel));
        focus_list.push((Hit::ConfirmOk, danger));
        focus_list.push((Hit::ConfirmCancel, cancel));
        clickables.push((Hit::ConfirmOk, danger));
        clickables.push((Hit::ConfirmCancel, cancel));
    }

    UiLayout {
        w,
        h,
        top_pills: [(Hit::TopSound, [0.0; 4]), (Hit::TabLibrary, [0.0; 4]), (Hit::TabSettings, [0.0; 4])],
        lib_header_y: 0.0,
        add_btn: None,
        banner_panel: None,
        banner_kill: None,
        grid_clip: [0.0, 0.0, w, h],
        grid_content_h: 0.0,
        grid_view_h: 0.0,
        cards: Vec::new(),
        settings_panel: [0.0; 4],
        settings_clip: [0.0; 4],
        settings_rows: Vec::new(),
        settings_q_rect: [0.0; 4],
        slider_track: (0.0, 0.0, 0.0),
        settings_content_h: 0.0,
        settings_view_h: 0.0,
        modal_panel: Some(panel),
        modal_clip,
        modal_fields,
        modal_cancel,
        modal_save,
        modal_content_h,
        modal_view_h,
        confirm_btns,
        focus_list,
        clickables,
    }
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

pub fn draw(s: &mut Surface, dw: &IDWriteFactory, fonts: &Fonts, d: &ViewData, icon_for: &dyn Fn(&str) -> Option<ID2D1Bitmap>, l: &UiLayout) {
    unsafe {
        s.bg.SetCenter(windows_numerics::Vector2 { X: l.w, Y: 0.0 });
        s.bg.SetRadiusX(l.w.max(l.h) * 1.15);
        s.bg.SetRadiusY(l.w.max(l.h) * 1.15);
        s.ctx.FillRectangle(&rect(0.0, 0.0, l.w, l.h), &s.bg);
    }

    if d.modal.is_none() {
        draw_top_bar(s, fonts, d, l);
        if let (Some(b), Some(panel)) = (&d.banner, l.banner_panel) {
            draw_banner(s, fonts, b, d.focused.as_ref(), panel, l.banner_kill);
        }
        match d.tab {
            Tab::Library => draw_library(s, fonts, d, icon_for, l),
            Tab::Settings => draw_settings(s, dw, fonts, d, l),
        }
    }
    if let Some(m) = &d.modal {
        draw_modal(s, dw, fonts, m, d, l);
    }
}

fn draw_top_bar(s: &mut Surface, fonts: &Fonts, d: &ViewData, l: &UiLayout) {
    s.fill_rgb_circle(34.0, 35.0, 6.0); // 12x12 RGB dot
    s.text("T-BAR", &fonts.brand, rect(52.0, 18.0, 220.0, 52.0), rgba(WHITE, 1.0));

    for (hit, r) in &l.top_pills {
        let is_active = match hit {
            Hit::TabLibrary => d.tab == Tab::Library,
            Hit::TabSettings => d.tab == Tab::Settings,
            _ => false,
        };
        let label = match hit {
            Hit::TopSound => {
                if d.sound_on {
                    "Sound: ON"
                } else {
                    "Sound: OFF"
                }
            }
            Hit::TabLibrary => "Library",
            _ => "Settings",
        };
        let hov = d.hovered.as_ref() == Some(hit);
        if is_active {
            s.fill_rrect(rect(r[0], r[1], r[2], r[3]), 17.0, rgba(0xe2f1ff, 1.0)); // #e2f1ff bg
            s.text(label, &fonts.pill, rect(r[0], r[1], r[2], r[3]), rgba(0x0b1220, 1.0)); // #0b1220 text
        } else {
            s.fill_rrect(rect(r[0], r[1], r[2], r[3]), 17.0, rgba(WHITE, if hov { 0.14 } else { 0.07 }));
            let fg = if *hit == Hit::TopSound && !d.sound_on { MUTED } else { SOFT };
            s.text(label, &fonts.pill, rect(r[0], r[1], r[2], r[3]), rgba(fg, 1.0));
        }
        if d.focused.as_ref() == Some(hit) {
            s.stroke_rrect(rect(r[0] - 2.0, r[1] - 2.0, r[2] + 2.0, r[3] + 2.0), 19.0, rgba(SKY, 1.0), 1.8);
        }
    }
}

fn draw_banner(s: &mut Surface, fonts: &Fonts, b: &ViewBanner, focused: Option<&Hit>, panel: Rect4, kill: Option<Rect4>) {
    s.fill_rrect(rect(panel[0], panel[1], panel[2], panel[3]), 14.0, rgba(0x0ea5e9, 0.15));
    s.stroke_rrect(rect(panel[0], panel[1], panel[2], panel[3]), 14.0, rgba(0x38bdf8, 0.4), 1.2);
    s.fill_circle(panel[0] + 20.0, panel[1] + 26.0, 5.0, rgba(GREEN, 1.0));
    let txt = format!("{}   •   {}", b.game_name, b.detail);
    s.text(&txt, &fonts.body_bold, rect(panel[0] + 34.0, panel[1], panel[2] - 165.0, panel[3]), rgba(SOFT, 1.0));

    if let Some(kr) = kill {
        s.fill_rrect(rect(kr[0], kr[1], kr[2], kr[3]), 8.0, rgba(0xdc2626, 1.0));
        s.text("Force Kill", &fonts.card_btn, rect(kr[0], kr[1], kr[2], kr[3]), rgba(WHITE, 1.0));
        if focused == Some(&Hit::BannerKill) {
            s.stroke_rrect(rect(kr[0] - 2.0, kr[1] - 2.0, kr[2] + 2.0, kr[3] + 2.0), 10.0, rgba(WHITE, 1.0), 2.0);
        }
    }
}

fn draw_library(s: &mut Surface, fonts: &Fonts, d: &ViewData, icon_for: &dyn Fn(&str) -> Option<ID2D1Bitmap>, l: &UiLayout) {
    s.text("Your Games", &fonts.h1, rect(28.0, l.lib_header_y - 4.0, 460.0, l.lib_header_y + 30.0), rgba(WHITE, 1.0));
    if let Some(ar) = l.add_btn {
        let hov = d.hovered.as_ref() == Some(&Hit::AddGame);
        s.fill_rrect(rect(ar[0], ar[1], ar[2], ar[3]), 10.0, rgba(SKY, if hov { 1.0 } else { 0.92 }));
        s.text("+ Add Game", &fonts.btn, rect(ar[0], ar[1], ar[2], ar[3]), rgba(0x0b1220, 1.0));
        if d.focused.as_ref() == Some(&Hit::AddGame) {
            s.stroke_rrect(rect(ar[0] - 2.0, ar[1] - 2.0, ar[2] + 2.0, ar[3] + 2.0), 12.0, rgba(WHITE, 1.0), 2.0);
        }
    }
    s.text(
        "Tap controller Home for T-BAR overlay • A launch • B hide to tray.",
        &fonts.small,
        rect(28.0, l.lib_header_y + 34.0, l.grid_clip[2] - 20.0, l.lib_header_y + 58.0),
        rgba(MUTED, 1.0),
    );

    unsafe {
        s.ctx.PushAxisAlignedClip(&rect(l.grid_clip[0], l.grid_clip[1], l.grid_clip[2], l.grid_clip[3]), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    }
    if d.cards.is_empty() {
        let cy = l.grid_clip[1] + (l.grid_view_h * 0.30).max(24.0);
        s.text("Your library is empty", &fonts.h1, rect(l.grid_clip[0] + 8.0, cy, l.grid_clip[2], cy + 34.0), rgba(SOFT, 1.0));
        s.text("Click “+ Add Game” above to add your first game.", &fonts.body, rect(l.grid_clip[0] + 8.0, cy + 36.0, l.grid_clip[2], cy + 64.0), rgba(MUTED, 1.0));
    }
    for cb in &l.cards {
        if cb.rect[3] < l.grid_clip[1] || cb.rect[1] > l.grid_clip[3] {
            continue;
        }
        draw_card(s, fonts, d, icon_for, cb);
    }
    unsafe { s.ctx.PopAxisAlignedClip() };

    draw_scrollbar(s, l.grid_clip, l.grid_content_h, l.grid_view_h, d.scroll);
}

fn draw_card(s: &mut Surface, fonts: &Fonts, d: &ViewData, icon_for: &dyn Fn(&str) -> Option<ID2D1Bitmap>, cb: &CardBox) {
    let r = cb.rect;
    s.fill_rrect(rect(r[0], r[1], r[2], r[3]), 16.0, rgba(WHITE, 0.05));
    s.stroke_rrect(rect(r[0] + 0.5, r[1] + 0.5, r[2] - 0.5, r[3] - 0.5), 15.5, rgba(WHITE, 0.07), 1.0);

    let focused_card = d.focused.as_ref().and_then(|h| match h {
        Hit::CardLaunch(id) | Hit::CardEdit(id) | Hit::CardRemove(id) => Some(id.as_str()),
        _ => None,
    });
    if focused_card == Some(cb.game_id.as_str()) {
        s.stroke_card_rgb(r, 16.0, 2.5);
    }

    let ix = cb.icon_rect;
    if let Some(bmp) = icon_for(&cb.game_id) {
        s.draw_bmp(&bmp, [ix[0], ix[1], ix[2], ix[3]]);
    } else {
        let (cr, cg, cb_) = ui_logic::letter_color(&cb.name);
        let col = ((cr as u32) << 16) | ((cg as u32) << 8) | cb_ as u32;
        s.fill_circle((ix[0] + ix[2]) / 2.0, (ix[1] + ix[3]) / 2.0, 28.0, rgba(col, 0.85));
        let letter = ui_logic::initial_letter(&cb.name);
        s.text(&letter, &fonts.icon_letter, rect(ix[0], ix[1], ix[2], ix[3]), rgba(WHITE, 1.0));
    }

    let nr = r[2] - 14.0;
    s.text(&cb.name, &fonts.body_bold, rect(ix[2] + 12.0, r[1] + 16.0, nr, r[1] + 44.0), rgba(WHITE, 1.0));
    let pt_w = if cb.running { 76.0 } else { (nr - (ix[2] + 12.0)).max(58.0) };
    s.text(&cb.playtime, &fonts.body_bold, rect(ix[2] + 12.0, r[1] + 46.0, ix[2] + 12.0 + pt_w, r[1] + 72.0), rgba(SKY_TEXT, 1.0));
    if cb.running {
        let lx = ix[2] + 12.0 + pt_w + 6.0;
        let live = [lx, r[1] + 48.0, lx + 52.0, r[1] + 70.0];
        s.fill_rrect(rect(live[0], live[1], live[2], live[3]), 11.0, rgba(0x22c55e, 0.20));
        s.text("LIVE", &fonts.small_center, rect(live[0], live[1], live[2], live[3]), rgba(GREEN, 1.0));
    }

    for (i, (hit, br)) in cb.btns.iter().enumerate() {
        let hov = d.hovered.as_ref() == Some(hit);
        let foc = d.focused.as_ref() == Some(hit);
        match i {
            0 => {
                s.fill_rrect(rect(br[0], br[1], br[2], br[3]), 8.0, rgba(SKY, if hov { 1.0 } else { 0.90 }));
                s.text("Launch", &fonts.card_btn, rect(br[0], br[1], br[2], br[3]), rgba(0x0b1220, 1.0));
            }
            1 => {
                s.fill_rrect(rect(br[0], br[1], br[2], br[3]), 8.0, rgba(WHITE, if hov { 0.18 } else { 0.10 }));
                s.text("Edit", &fonts.card_btn, rect(br[0], br[1], br[2], br[3]), rgba(SOFT, 1.0));
            }
            _ => {
                s.fill_rrect(rect(br[0], br[1], br[2], br[3]), 8.0, rgba(0xff2e93, if hov { 0.28 } else { 0.15 }));
                s.text("Remove", &fonts.card_btn, rect(br[0], br[1], br[2], br[3]), rgba(0xffb3d1, 1.0));
            }
        }
        if foc {
            s.stroke_rrect(rect(br[0] - 1.5, br[1] - 1.5, br[2] + 1.5, br[3] + 1.5), 9.0, rgba(0xe2f1ff, 1.0), 2.0);
        }
    }
}

fn draw_scrollbar(s: &mut Surface, clip: Rect4, content_h: f32, view_h: f32, scroll: f32) {
    if content_h <= view_h + 1.0 {
        return;
    }
    let track_h = (clip[3] - clip[1]).max(1.0);
    let thumb_h = (view_h / content_h * track_h).max(28.0);
    let frac = (scroll / (content_h - view_h).max(1.0)).clamp(0.0, 1.0);
    let ty = clip[1] + frac * (track_h - thumb_h);
    s.fill_rrect(rect(clip[2] - 6.0, ty, clip[2] - 2.0, ty + thumb_h), 2.0, rgba(WHITE, 0.25));
}

fn draw_settings(s: &mut Surface, dw: &IDWriteFactory, fonts: &Fonts, d: &ViewData, l: &UiLayout) {
    s.text("Settings", &fonts.h1, rect(28.0, l.lib_header_y - 2.0, 420.0, l.lib_header_y + 28.0), rgba(WHITE, 1.0));
    let sp = l.settings_panel;
    s.fill_rrect(rect(sp[0], sp[1], sp[2], sp[3]), 16.0, rgba(WHITE, 0.05));

    unsafe {
        s.ctx.PushAxisAlignedClip(&rect(l.settings_clip[0], l.settings_clip[1], l.settings_clip[2], l.settings_clip[3]), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    }

    for row in &l.settings_rows {
        let focused = d.focused.as_ref() == Some(&Hit::Set(row.ctrl));
        match row.ctrl {
            SettingsControl::AutoStart | SettingsControl::Clock24h | SettingsControl::MuteSounds => {
                s.text(&row.label, &fonts.body, row_d(l, row.label_rect), rgba(SOFT, 1.0));
                if row.ctrl == SettingsControl::Clock24h {
                    let left = row.label_rect[2] + 12.0;
                    let right = row.rect[0] - 24.0;
                    if right - left >= 40.0 {
                        let r = rect(left, row.label_rect[1], right, row.label_rect[3]);
                        s.text(&format!("Now: {}", d.clock_preview), &fonts.small, r, rgba(SKY_TEXT, 1.0));
                    }
                }
                let on = match row.ctrl {
                    SettingsControl::AutoStart => d.settings.auto_start,
                    SettingsControl::Clock24h => d.settings.clock_24h,
                    _ => d.settings.ui_muted,
                };
                draw_toggle(s, row.rect, on);
            }
            SettingsControl::Volume => {
                s.text(&row.label, &fonts.body, row_d(l, row.label_rect), rgba(SOFT, 1.0));
                let (x0, x1, cy) = l.slider_track;
                let v = d.settings.ui_volume_pct.min(100) as f32 / 100.0;
                s.fill_rrect(rect(x0, cy - 2.5, x1, cy + 2.5), 2.5, rgba(WHITE, 0.16));
                if x1 > x0 && v > 0.0 {
                    s.fill_rrect(rect(x0, cy - 2.5, x0 + (x1 - x0) * v, cy + 2.5), 2.5, rgba(SKY, 1.0));
                }
                s.fill_circle(x0 + (x1 - x0) * v, cy, 9.0, rgba(0xe2f1ff, 1.0));
                s.text(&format!("{}%", d.settings.ui_volume_pct), &fonts.small_right, rect(x1 + 8.0, cy - 14.0, x1 + 54.0, cy + 14.0), rgba(SKY_TEXT, 1.0));
            }
            SettingsControl::Afterburner => {
                s.text(&row.label, &fonts.small, rect(row.label_rect[0], row.label_rect[1], row.label_rect[2], row.label_rect[3]), rgba(SOFT, 0.95));
                draw_input(s, dw, fonts, row.rect, &d.settings.afterburner, "Path to MSIAfterburner.exe", focused, d.caret_on);
            }
            SettingsControl::Rtss => {
                s.text(&row.label, &fonts.small, rect(row.label_rect[0], row.label_rect[1], row.label_rect[2], row.label_rect[3]), rgba(SOFT, 0.95));
                draw_input(s, dw, fonts, row.rect, &d.settings.rtss, "Path to RTSS.exe", focused, d.caret_on);
            }
            SettingsControl::AfterburnerBrowse | SettingsControl::RtssBrowse => {
                draw_small_button(s, fonts, row.rect, "Browse", d.hovered.as_ref() == Some(&Hit::Set(row.ctrl)), focused, false);
            }
            SettingsControl::Save => {
                draw_small_button(s, fonts, row.rect, "Save Settings", d.hovered.as_ref() == Some(&Hit::Set(row.ctrl)), focused, true);
                if let Some((msg, ok)) = &d.save_msg {
                    // #4ade80 green confirmation
                    s.text(msg, &fonts.body_bold, rect(row.rect[2] + 18.0, row.rect[1], l.settings_clip[2] - 6.0, row.rect[3]), rgba(if *ok { GREEN } else { RED }, 1.0));
                }
            }
        }
    }

    // Fixed Ctrl+Q note
    let q = l.settings_q_rect;
    let chip_w = 226.0_f32.min((q[2] - q[0]).max(80.0));
    s.fill_rrect(rect(q[0], q[1], q[0] + chip_w, q[3]), 8.0, rgba(SKY, 0.12));
    s.text("OSD hotkey: Ctrl + Q (fixed)", &fonts.small, rect(q[0] + 12.0, q[1], q[0] + chip_w - 4.0, q[3]), rgba(SKY_TEXT, 1.0));
    s.text("Fixed key — used to toggle the performance OSD.", &fonts.small, rect(q[0] + chip_w + 12.0, q[1], q[2], q[3]), rgba(MUTED, 1.0));

    unsafe { s.ctx.PopAxisAlignedClip() };
    draw_scrollbar(s, l.settings_clip, l.settings_content_h, l.settings_view_h, d.settings_scroll);
}

fn row_d(_l: &UiLayout, r: Rect4) -> D2D_RECT_F {
    rect(r[0], r[1], r[2], r[3])
}

fn draw_toggle(s: &mut Surface, r: Rect4, on: bool) {
    let w = (r[2] - r[0]).max(20.0);
    s.fill_rrect(rect(r[0], r[1], r[2], r[3]), w / 2.0, if on { rgba(SKY, 1.0) } else { rgba(WHITE, 0.20) });
    let cy = (r[1] + r[3]) / 2.0;
    let cx = if on { r[2] - 12.0 } else { r[0] + 12.0 };
    s.fill_circle(cx, cy, 9.0, rgba(WHITE, 1.0));
}

fn draw_small_button(s: &mut Surface, fonts: &Fonts, r: Rect4, label: &str, hov: bool, foc: bool, primary: bool) {
    if primary {
        s.fill_rrect(rect(r[0], r[1], r[2], r[3]), 9.0, rgba(SKY, if hov { 1.0 } else { 0.92 }));
        s.text(label, &fonts.btn, rect(r[0], r[1], r[2], r[3]), rgba(0x0b1220, 1.0));
    } else {
        s.fill_rrect(rect(r[0], r[1], r[2], r[3]), 8.0, rgba(WHITE, if hov { 0.18 } else { 0.10 }));
        s.text(label, &fonts.card_btn, rect(r[0], r[1], r[2], r[3]), rgba(SOFT, 1.0));
    }
    if foc {
        s.stroke_rrect(rect(r[0] - 1.5, r[1] - 1.5, r[2] + 1.5, r[3] + 1.5), 10.0, rgba(0xe2f1ff, 1.0), 2.0);
    }
}

fn draw_input(s: &mut Surface, dw: &IDWriteFactory, fonts: &Fonts, r: Rect4, tf: &TextField, placeholder: &str, focused: bool, caret_on: bool) {
    s.fill_rrect(rect(r[0], r[1], r[2], r[3]), 7.0, rgba(0x0b0f18, 0.72));
    s.stroke_rrect(
        rect(r[0], r[1], r[2], r[3]),
        7.0,
        rgba(if focused { SKY } else { WHITE }, if focused { 0.95 } else { 0.16 }),
        if focused { 1.6 } else { 1.0 },
    );

    let inner = rect(r[0] + 10.0, r[1] + 1.0, r[2] - 10.0, r[3] - 1.0);
    if tf.is_empty() {
        s.text(placeholder, &fonts.small, inner, rgba(MUTED, 0.72));
        if focused && caret_on {
            s.fill_rrect(rect(r[0] + 10.0, r[1] + 8.0, r[0] + 11.5, r[3] - 8.0), 0.5, rgba(SKY, 1.0));
        }
        return;
    }

    unsafe { s.ctx.PushAxisAlignedClip(&inner, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
    let inner_w = (r[2] - r[0] - 20.0).max(10.0);
    let cursor_x = if focused { measure_prefix(dw, &fonts.input, &tf.text, tf.cursor_utf16()) } else { 0.0 };
    let shift_x = if focused { (cursor_x - (inner_w - 16.0)).max(0.0) } else { 0.0 };
    if focused && tf.selected_all {
        s.fill_rect(inner, rgba(SKY, 0.32));
    }
    let ox = r[0] + 10.0 - shift_x;
    s.text(&tf.text, &fonts.input, rect(ox, r[1], ox + shift_x + inner_w + 400.0, r[3]), rgba(0xf1f5f9, 1.0));
    if focused && caret_on && !tf.selected_all {
        let cx = (r[0] + 10.0 + cursor_x - shift_x).min(r[2] - 12.0);
        s.fill_rrect(rect(cx, r[1] + 8.0, cx + 1.5, r[3] - 8.0), 0.5, rgba(SKY, 1.0));
    }
    unsafe { s.ctx.PopAxisAlignedClip() };
}

// ---------------------------------------------------------------------------
// Modals
// ---------------------------------------------------------------------------

const MODAL_FIELDS_META: [(ModalControl, &str, &str); 10] = [
    (ModalControl::Name, "Game Name", "e.g. Cyberpunk 2077"),
    (ModalControl::Exe, "Game Executable (.exe)", "Path to the game's .exe (or click Browse)"),
    (ModalControl::ExeBrowse, "", ""),
    (ModalControl::Logo, "Custom Logo / Icon", "Optional — custom icon or logo (.png, .jpg, .ico)"),
    (ModalControl::LogoBrowse, "", ""),
    (ModalControl::Args, "Launch Arguments", "Optional — e.g. -windowed -novid"),
    (ModalControl::WorkDir, "Working Directory", "Optional — defaults to the game's folder"),
    (ModalControl::Tracked, "Actual Game Executable", "Optional — real game .exe if launched by a launcher"),
    (ModalControl::TrackedBrowse, "", ""),
    (ModalControl::Playtime, "Playtime (hours)", "0"),
];

fn field_label_and_placeholder(ctrl: ModalControl) -> (&'static str, &'static str) {
    for (c, lbl, ph) in MODAL_FIELDS_META {
        if c == ctrl {
            return (lbl, ph);
        }
    }
    ("", "")
}

fn draw_modal(s: &mut Surface, dw: &IDWriteFactory, fonts: &Fonts, m: &ModalKind, d: &ViewData, l: &UiLayout) {
    // Dim backdrop
    s.fill_rect(rect(0.0, 0.0, l.w, l.h), rgba(0x04060c, 0.68));
    let Some(p) = l.modal_panel else { return };
    // Modal panel #121826, radius 18px
    s.fill_rrect(rect(p[0], p[1], p[2], p[3]), 18.0, rgba(MODAL_BG, 1.0));
    s.stroke_rrect(rect(p[0] + 0.5, p[1] + 0.5, p[2] - 0.5, p[3] - 0.5), 17.5, rgba(WHITE, 0.12), 1.0);

    if let Some(f) = m.game_form() {
        s.text(if f.id.is_some() { "Edit Game" } else { "Add Game" }, &fonts.brand, rect(p[0] + 26.0, p[1] + 16.0, p[2] - 26.0, p[1] + 50.0), rgba(WHITE, 1.0));

        unsafe {
            s.ctx.PushAxisAlignedClip(&rect(l.modal_clip[0], l.modal_clip[1], l.modal_clip[2], l.modal_clip[3]), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }

        for (ctrl, r) in &l.modal_fields {
            if let Some(tf) = field_ref(f, *ctrl) {
                let (lbl, ph) = field_label_and_placeholder(*ctrl);
                let label_rect = rect(r[0], r[1] - 21.0, l.modal_clip[2], r[1] - 2.0);
                s.text(lbl, &fonts.small, label_rect, rgba(SOFT, 0.95));
                let is_focused = f.focus == *ctrl;
                draw_input(s, dw, fonts, *r, tf, ph, is_focused, d.caret_on);
                if *ctrl == ModalControl::Playtime {
                    s.text("hours (e.g. 2.5)", &fonts.small, rect(r[2] + 14.0, r[1], l.modal_clip[2], r[3]), rgba(MUTED, 1.0));
                }
            } else {
                // Browse button
                draw_small_button(s, fonts, *r, "Browse", d.hovered.as_ref() == Some(&Hit::Modal(*ctrl)), d.focused.as_ref() == Some(&Hit::Modal(*ctrl)), false);
            }
        }

        unsafe { s.ctx.PopAxisAlignedClip() };
        draw_scrollbar(s, l.modal_clip, l.modal_content_h, l.modal_view_h, d.modal_scroll);

        if let (Some(cr), Some(sr)) = (l.modal_cancel, l.modal_save) {
            draw_small_button(s, fonts, cr, "Cancel", d.hovered.as_ref() == Some(&Hit::Modal(ModalControl::Cancel)), d.focused.as_ref() == Some(&Hit::Modal(ModalControl::Cancel)), false);
            draw_small_button(s, fonts, sr, "Save Game", d.hovered.as_ref() == Some(&Hit::Modal(ModalControl::Save)), d.focused.as_ref() == Some(&Hit::Modal(ModalControl::Save)), true);
        }
        // Error message (red) or subtle hint above buttons
        if let Some(err) = &f.error {
            s.text(err, &fonts.small, rect(p[0] + 26.0, p[3] - 84.0, p[2] - 26.0, p[3] - 54.0), rgba(RED, 1.0));
        } else {
            s.text("Tab / Arrows: move   •   Enter: confirm   •   Esc: cancel", &fonts.small, rect(p[0] + 26.0, p[3] - 80.0, p[2] - 26.0, p[3] - 54.0), rgba(MUTED, 0.85));
        }
        return;
    }

    // Confirmation card (vertical stacked: danger top, Cancel bottom, Cancel focused by default)
    let (title, subtitle, ok_label): (String, String, &str) = match m {
        ModalKind::ConfirmRemove { name, .. } => (
            format!("Remove {}?", name),
            "Only removes it from your T-BAR library. Your game files on disk stay untouched.".to_string(),
            "Remove",
        ),
        ModalKind::ConfirmSwitch { new_game, running_name, .. } => (
            format!("Switch to {}?", new_game.name),
            format!("{} is running and will be closed (playtime saved) to launch this game.", running_name),
            "Quit & Switch",
        ),
        ModalKind::Game(_) => unreachable!(),
    };
    s.text(&title, &fonts.brand, rect(p[0] + 26.0, p[1] + 20.0, p[2] - 26.0, p[1] + 50.0), rgba(WHITE, 1.0));
    s.text(&subtitle, &fonts.wrap, rect(p[0] + 26.0, p[1] + 56.0, p[2] - 26.0, p[1] + 96.0), rgba(SOFT, 0.9));
    if let Some((danger_r, cancel_r)) = l.confirm_btns {
        let foc_ok = d.focused.as_ref() == Some(&Hit::ConfirmOk);
        let foc_cancel = d.focused.as_ref() == Some(&Hit::ConfirmCancel);
        // Danger top button
        s.fill_rrect(rect(danger_r[0], danger_r[1], danger_r[2], danger_r[3]), 9.0, rgba(0xdc2626, 1.0));
        s.text(ok_label, &fonts.btn, rect(danger_r[0], danger_r[1], danger_r[2], danger_r[3]), rgba(WHITE, 1.0));
        if foc_ok {
            s.stroke_rrect(rect(danger_r[0] - 2.0, danger_r[1] - 2.0, danger_r[2] + 2.0, danger_r[3] + 2.0), 11.0, rgba(WHITE, 1.0), 2.0);
        }
        // Cancel bottom button (38px)
        s.fill_rrect(rect(cancel_r[0], cancel_r[1], cancel_r[2], cancel_r[3]), 9.0, rgba(WHITE, 0.10));
        s.text("Cancel", &fonts.btn, rect(cancel_r[0], cancel_r[1], cancel_r[2], cancel_r[3]), rgba(SOFT, 1.0));
        if foc_cancel {
            s.stroke_rrect(rect(cancel_r[0] - 2.0, cancel_r[1] - 2.0, cancel_r[2] + 2.0, cancel_r[3] + 2.0), 11.0, rgba(SKY, 1.0), 2.0);
        }
    }
}

fn field_ref<'a>(f: &'a GameForm, c: ModalControl) -> Option<&'a TextField> {
    match c {
        ModalControl::Name => Some(&f.name),
        ModalControl::Exe => Some(&f.exe_path),
        ModalControl::Logo => Some(&f.logo_path),
        ModalControl::Args => Some(&f.args),
        ModalControl::WorkDir => Some(&f.working_dir),
        ModalControl::Tracked => Some(&f.tracked_exe_path),
        ModalControl::Playtime => Some(&f.playtime),
        _ => None,
    }
}

/// X offset (in DIPs) of a UTF-16 cursor position in `text` with format `fmt`.
pub fn measure_prefix(dw: &IDWriteFactory, fmt: &windows::Win32::Graphics::DirectWrite::IDWriteTextFormat, text: &str, utf16_pos: u32) -> f32 {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        if let Ok(layout) = dw.CreateTextLayout(&wide, fmt, 20000.0, 1000.0) {
            let mut x = 0.0f32;
            let mut y = 0.0f32;
            let mut m: windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS = std::mem::zeroed();
            let pos = (utf16_pos as usize).min(wide.len()) as u32;
            if layout.HitTestTextPosition(pos, false, &mut x, &mut y, &mut m).is_ok() {
                return x;
            }
        }
    }
    0.0
}

/// UTF-16 cursor position from an x coordinate relative to the start of `text`.
pub fn utf16_at_x(dw: &IDWriteFactory, fmt: &windows::Win32::Graphics::DirectWrite::IDWriteTextFormat, text: &str, x: f32) -> u32 {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        if let Ok(layout) = dw.CreateTextLayout(&wide, fmt, 20000.0, 1000.0) {
            let mut trailing = false.into();
            let mut inside = false.into();
            let mut m: windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS = std::mem::zeroed();
            if layout.HitTestPoint(x.max(0.0), 10.0, &mut trailing, &mut inside, &mut m).is_ok() {
                return (m.textPosition + if trailing.0 != 0 { m.length } else { 0 }).min(wide.len() as u32);
            }
        }
    }
    wide.len() as u32
}
