//! Pure display / editing rules shared by the Launcher and the Overlay Bar.

/// Playtime display rule.
/// * under 1 hour  -> whole minutes: `0m`, `12m`, `59m`
/// * 1 hour and up -> hours with one decimal: `1.0h`, `2.5h`, `14.3h`
pub fn format_hours(secs: u64) -> String {
    if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        // round half up to tenths of an hour, in integer maths (no float surprises)
        let tenths = (secs as u128 * 10 + 1800) / 3600;
        format!("{}.{}h", tenths / 10, tenths % 10)
    }
}

/// `HH:MM` clock formatted according to 24-hour setting (`clock_24h`).
pub fn format_clock(hour: u32, minute: u32, clock_24h: bool) -> String {
    if clock_24h {
        format!("{:02}:{:02}", hour % 24, minute % 60)
    } else {
        let suffix = if hour % 24 < 12 { "AM" } else { "PM" };
        let mut h12 = hour % 12;
        if h12 == 0 {
            h12 = 12;
        }
        format!("{}:{:02} {}", h12, minute % 60, suffix)
    }
}

/// `HH:MM:SS` for the live / frozen session badge.
pub fn format_session(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
}

/// Text shown in the "Playtime (hours)" field when the editor opens.
pub fn hours_field_text(secs: u64) -> String {
    format!("{:.1}", secs as f64 / 3600.0)
}

/// Parse what the user typed in the Playtime field. Accepts `1`, `1.5`, `1,5`.
pub fn parse_hours(text: &str) -> Option<f64> {
    let t = text.trim().replace(',', ".");
    let v: f64 = t.parse().ok()?;
    if v.is_finite() && v >= 0.0 {
        Some(v)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaytimeChoice {
    pub secs: u64,
    pub edited: bool,
}

/// Decide what playtime to store when the user saves the Edit Game form.
///
/// * `current_secs`  – playtime currently stored (may have grown while the editor was open!)
/// * `original_text` – what the field contained when the editor opened
/// * `edited_text`   – what the field contains now
///
/// Only a *numeric* change counts as an edit (`1` vs `1.0` does not). If the user did not edit it,
/// `current_secs` is kept, so a session that finished meanwhile is never overwritten.
/// An unparsable edit is ignored (the UI should validate with [`parse_hours`] first).
pub fn resolve_playtime(current_secs: u64, original_text: &str, edited_text: &str) -> PlaytimeChoice {
    let keep = PlaytimeChoice { secs: current_secs, edited: false };
    let original = if original_text.trim().is_empty() { Some(0.0) } else { parse_hours(original_text) };
    let (Some(o), Some(e)) = (original, parse_hours(edited_text)) else { return keep };
    if (o - e).abs() < 1e-9 {
        keep
    } else {
        PlaytimeChoice { secs: (e * 3600.0).round() as u64, edited: true }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minutes_under_one_hour() {
        assert_eq!(format_hours(0), "0m");
        assert_eq!(format_hours(59), "0m");
        assert_eq!(format_hours(60), "1m");
        assert_eq!(format_hours(12 * 60), "12m");
        assert_eq!(format_hours(45 * 60 + 59), "45m");
        assert_eq!(format_hours(3599), "59m");
    }

    #[test]
    fn hours_from_one_hour_up() {
        assert_eq!(format_hours(3600), "1.0h");
        assert_eq!(format_hours(5400), "1.5h");
        assert_eq!(format_hours(9000), "2.5h");
        assert_eq!(format_hours((14.3 * 3600.0) as u64 + 5), "14.3h");
        assert_eq!(format_hours(36000), "10.0h");
    }

    #[test]
    fn hour_rounding_and_extremes() {
        assert_eq!(format_hours(7020), "2.0h"); // 1.95h rounds up
        assert_eq!(format_hours(3600 + 179), "1.0h");
        assert_eq!(format_hours(3600 + 180), "1.1h"); // 0.05h rounds up
        assert_eq!(format_hours(u64::MAX).ends_with('h'), true);
    }

    #[test]
    fn clock_formatting_12_24() {
        assert_eq!(format_clock(0, 5, true), "00:05");
        assert_eq!(format_clock(0, 5, false), "12:05 AM");
        assert_eq!(format_clock(12, 0, false), "12:00 PM");
        assert_eq!(format_clock(13, 7, true), "13:07");
        assert_eq!(format_clock(13, 7, false), "1:07 PM");
        assert_eq!(format_clock(23, 59, false), "11:59 PM");
    }

    #[test]
    fn session_clock() {
        assert_eq!(format_session(0), "00:00:00");
        assert_eq!(format_session(61), "00:01:01");
        assert_eq!(format_session(3661), "01:01:01");
        assert_eq!(format_session(100 * 3600), "100:00:00");
    }

    #[test]
    fn field_text_and_parse() {
        assert_eq!(hours_field_text(5400), "1.5");
        assert_eq!(hours_field_text(0), "0.0");
        assert_eq!(parse_hours(" 1,5 "), Some(1.5));
        assert_eq!(parse_hours("2"), Some(2.0));
        assert_eq!(parse_hours("-1"), None);
        assert_eq!(parse_hours("abc"), None);
        assert_eq!(parse_hours(""), None);
        assert_eq!(parse_hours("NaN"), None);
        assert_eq!(parse_hours("inf"), None);
    }

    #[test]
    fn formatting_only_change_is_not_an_edit() {
        let c = resolve_playtime(5400, "1.5", "1.50");
        assert_eq!(c, PlaytimeChoice { secs: 5400, edited: false });
        let c = resolve_playtime(3600, "1.0", "1");
        assert!(!c.edited);
        let c = resolve_playtime(3600, "1.0", "1,0");
        assert!(!c.edited);
    }

    #[test]
    fn concurrent_playtime_is_preserved_unless_edited() {
        // editor opened at 1.5h; a session ended meanwhile -> stored is now 2.5h
        let c = resolve_playtime(9000, "1.5", "1.5");
        assert_eq!(c, PlaytimeChoice { secs: 9000, edited: false });
        // explicit change wins
        let c = resolve_playtime(9000, "1.5", "3");
        assert_eq!(c, PlaytimeChoice { secs: 10800, edited: true });
        // change to zero is an edit too
        let c = resolve_playtime(9000, "1.5", "0");
        assert_eq!(c, PlaytimeChoice { secs: 0, edited: true });
    }

    #[test]
    fn new_game_and_bad_input() {
        assert_eq!(resolve_playtime(0, "", "2"), PlaytimeChoice { secs: 7200, edited: true });
        assert_eq!(resolve_playtime(0, "", ""), PlaytimeChoice { secs: 0, edited: false });
        assert!(!resolve_playtime(100, "1.0", "oops").edited);
        assert_eq!(resolve_playtime(100, "1.0", "oops").secs, 100);
    }
}

// ---- Library sorting, spatial navigation & scrolling (pure) ----------------

pub type Rect4 = [f32; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir4 {
    Up,
    Down,
    Left,
    Right,
}

impl Dir4 {
    pub fn to_nav(self) -> crate::gamepad::NavEvent {
        match self {
            Dir4::Up => crate::gamepad::NavEvent::Up,
            Dir4::Down => crate::gamepad::NavEvent::Down,
            Dir4::Left => crate::gamepad::NavEvent::Left,
            Dir4::Right => crate::gamepad::NavEvent::Right,
        }
    }
}

/// Sort order: running first -> `last_played` desc -> `playtime_seconds` desc -> name A-Z.
/// Returns indices into `games`.
pub fn sort_games(games: &[crate::model::Game], is_running: &dyn Fn(&str) -> bool) -> Vec<usize> {
    let mut keys: Vec<(usize, bool, u64, u64, String)> = games
        .iter()
        .enumerate()
        .map(|(i, g)| {
            (i, is_running(&g.id), g.last_played.unwrap_or(0), g.playtime_seconds, g.name.to_lowercase())
        })
        .collect();
    keys.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| a.4.cmp(&b.4))
    });
    keys.into_iter().map(|k| k.0).collect()
}

fn overlap_1d(a0: f32, a1: f32, b0: f32, b1: f32) -> bool {
    a0 < b1 && a1 > b0
}

/// Pick the best neighbouring rectangle in direction `dir`.
/// `origin` is the focused control's rect; `candidates` are the *other* control rects.
pub fn best_in_direction(origin: Rect4, candidates: &[Rect4], dir: Dir4) -> Option<usize> {
    let ox = (origin[0] + origin[2]) / 2.0;
    let oy = (origin[1] + origin[3]) / 2.0;
    let mut best: Option<(usize, f32)> = None;
    for (i, c) in candidates.iter().enumerate() {
        let cx = (c[0] + c[2]) / 2.0;
        let cy = (c[1] + c[3]) / 2.0;
        let primary = match dir {
            Dir4::Right => cx - ox,
            Dir4::Left => ox - cx,
            Dir4::Down => cy - oy,
            Dir4::Up => oy - cy,
        };
        if primary <= 4.0 {
            continue; // not meaningfully in that direction
        }
        let (perp, aligned) = match dir {
            Dir4::Left | Dir4::Right => ((cy - oy).abs(), overlap_1d(c[1], c[3], origin[1], origin[3])),
            Dir4::Up | Dir4::Down => ((cx - ox).abs(), overlap_1d(c[0], c[2], origin[0], origin[2])),
        };
        let score = if aligned { primary + perp * 0.5 } else { primary * 2.0 + perp * 3.0 };
        if best.map(|(_, s)| score < s - 0.001).unwrap_or(true) {
            best = Some((i, score));
        }
    }
    best.map(|(i, _)| i)
}

pub fn max_scroll(content_h: f32, view_h: f32) -> f32 {
    (content_h - view_h).max(0.0)
}

pub fn clamp_scroll(scroll: f32, content_h: f32, view_h: f32) -> f32 {
    let hi = max_scroll(content_h, view_h);
    if !scroll.is_finite() || !hi.is_finite() {
        return 0.0;
    }
    scroll.clamp(0.0, hi)
}

/// Adjust scroll (relative to `top_offset` in content coordinates) so `item` is inside view.
pub fn scroll_to_reveal(scroll: f32, view_h: f32, item_top: f32, item_bottom: f32, content_h: f32) -> f32 {
    let mut s = scroll;
    if item_top < s {
        s = item_top - 8.0;
    } else if item_bottom > s + view_h {
        s = item_bottom - view_h + 8.0;
    }
    clamp_scroll(s, content_h, view_h)
}

/// Compute the new scroll given screen-space item coordinates and `view_top` of the clipped area.
pub fn reveal_screen_scroll(cur_scroll: f32, view_top: f32, view_h: f32, item_top_screen: f32, item_bottom_screen: f32, content_h: f32) -> f32 {
    // Convert screen coordinates back into content coordinates.
    let rel_top = item_top_screen - view_top + cur_scroll;
    let rel_bottom = item_bottom_screen - view_top + cur_scroll;
    scroll_to_reveal(cur_scroll, view_h, rel_top, rel_bottom, content_h)
}

/// First letter (or symbol) of a game name for the letter-tile fallback icon.
pub fn initial_letter(name: &str) -> String {
    let t = name.trim();
    for ch in t.chars() {
        if ch.is_alphanumeric() {
            return ch.to_uppercase().collect();
        }
    }
    t.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".to_string())
}

/// Deterministic accent colour for letter-tile icons (matches the dark/cyan/violet palette).
pub fn letter_color(name: &str) -> (u8, u8, u8) {
    const PALETTE: [(u8, u8, u8); 6] = [
        (56, 189, 248),  // sky
        (139, 92, 246),  // violet
        (255, 46, 147),  // pink
        (16, 185, 129),  // emerald
        (14, 165, 233),  // blue
        (244, 114, 182), // rose
    ];
    let mut h: u64 = 0xcbf29ce484222325;
    for b in name.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    PALETTE[(h % PALETTE.len() as u64) as usize]
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use crate::model::Game;

    fn g(name: &str, play: u64, last: Option<u64>) -> Game {
        let mut g = Game::new(name, "x.exe");
        g.playtime_seconds = play;
        g.last_played = last;
        g
    }

    #[test]
    fn sort_order_running_lastplayed_playtime() {
        let games = vec![
            g("Alpha", 9000, Some(100)),
            g("Beta", 1000, Some(300)),
            g("Gamma", 50000, Some(50)), // running -> must come first
            g("Delta", 4000, Some(300)), // tied last_played with Beta -> higher playtime wins
            g("NeverPlayed", 999999, None),
        ];
        let order = sort_games(&games, &|id| id == &games[2].id);
        let names: Vec<&str> = order.iter().map(|&i| games[i].name.as_str()).collect();
        assert_eq!(names, vec!["Gamma", "Delta", "Beta", "Alpha", "NeverPlayed"]);
    }

    #[test]
    fn spatial_grid_moves_predictably() {
        // 2 rows x 3 cols of button rects (spacing 100x100, w=80 h=40)
        let mut rects = Vec::new();
        for r in 0..2 {
            for c in 0..3 {
                let x = 20.0 + c as f32 * 120.0;
                let y = 50.0 + r as f32 * 120.0;
                rects.push([x, y, x + 80.0, y + 40.0]);
            }
        }
        let origin = rects[1]; // row 0 middle
        let others: Vec<Rect4> = rects.iter().enumerate().filter(|(i, _)| *i != 1).map(|(_, r)| *r).collect();
        assert_eq!(best_in_direction(origin, &others, Dir4::Right), Some(1)); // row0 col2 = rects[2] = others[1]
        assert_eq!(best_in_direction(origin, &others, Dir4::Left), Some(0)); // row0 col0 = rects[0]
        assert_eq!(best_in_direction(origin, &others, Dir4::Down), Some(3)); // row1 col1 = rects[4] = others[3]
        assert_eq!(best_in_direction(origin, &others, Dir4::Up), None); // nothing above row 0
    }

    #[test]
    fn scroll_reveal_and_clamps() {
        assert_eq!(max_scroll(300.0, 500.0), 0.0);
        assert_eq!(clamp_scroll(-50.0, 1000.0, 400.0), 0.0);
        assert_eq!(clamp_scroll(9999.0, 1000.0, 400.0), 600.0);
        // item below view -> scrolls down just enough
        let s = scroll_to_reveal(0.0, 300.0, 380.0, 420.0, 800.0);
        assert!((s + 300.0) >= 420.0);
        assert!((s - (420.0 - 300.0 + 8.0)).abs() < 0.01);
        // item above view -> scrolls up
        let s2 = scroll_to_reveal(100.0, 300.0, 20.0, 60.0, 800.0);
        assert!((s2 - 12.0).abs() < 0.01);
    }

    #[test]
    fn reveal_screen_math() {
        // view from y=100..300 (h=200); item drawn at screen 300..340 (below bottom 300)
        let s = reveal_screen_scroll(0.0, 100.0, 200.0, 300.0, 340.0, 800.0);
        assert!((s - (340.0 - 100.0 - 200.0 + 8.0)).abs() < 0.01, "got {s}");
        // item already visible -> unchanged
        assert_eq!(reveal_screen_scroll(20.0, 100.0, 200.0, 120.0, 150.0, 800.0), 20.0);
        // item above -> moves scroll up
        let s3 = reveal_screen_scroll(200.0, 100.0, 200.0, 90.0, 120.0, 800.0);
        assert!(s3 < 200.0);
    }

    #[test]
    fn letter_fallback() {
        assert_eq!(initial_letter("  half-life"), "H");
        assert_eq!(initial_letter("巫师 3"), "巫");
        assert_eq!(initial_letter(""), "?");
        assert_eq!(letter_color("Doom"), letter_color("Doom"));
    }
}
