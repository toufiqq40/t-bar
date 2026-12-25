//! Generates the T-BAR tray/window icon in code (no .ico file needed):
//! a round dot with the cyan -> violet -> pink brand gradient.

/// Returns `size*size*4` bytes of BGRA (straight alpha), top-down.
pub fn render_bgra(size: u32) -> Vec<u8> {
    let s = size as f32;
    let c = s / 2.0;
    let radius = s * 0.44;
    let size_us = size as usize;
    let mut out = vec![0u8; size_us * size_us * 4];
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let d = ((px - c).powi(2) + (py - c).powi(2)).sqrt();
            // 1px anti-aliased edge
            let cover = (radius - d + 0.5).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            // diagonal gradient position 0..1
            let g = ((px + py) / (2.0 * s)).clamp(0.0, 1.0);
            let (r, gr, b) = gradient(g);
            let i = (y as usize * size_us + x as usize) * 4;
            out[i] = b;
            out[i + 1] = gr;
            out[i + 2] = r;
            out[i + 3] = (cover * 255.0).round() as u8;
        }
    }
    out
}

/// Premultiplied BGRA (top-down) required by Win32 32-bpp tray/window icons (`CreateDIBSection`).
pub fn render_bgra_premul(size: u32) -> Vec<u8> {
    let mut out = render_bgra(size);
    for px in out.chunks_exact_mut(4) {
        let a = px[3] as u32;
        px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
        px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
        px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
    }
    out
}

fn gradient(t: f32) -> (u8, u8, u8) {
    const A: (f32, f32, f32) = (0.0, 229.0, 255.0); // #00e5ff
    const B: (f32, f32, f32) = (139.0, 92.0, 246.0); // #8b5cf6
    const C: (f32, f32, f32) = (255.0, 46.0, 147.0); // #ff2e93
    let (from, to, k) = if t < 0.5 { (A, B, t * 2.0) } else { (B, C, (t - 0.5) * 2.0) };
    let m = |a: f32, b: f32| (a + (b - a) * k).round() as u8;
    (m(from.0, to.0), m(from.1, to.1), m(from.2, to.2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correct_buffer_size() {
        assert_eq!(render_bgra(32).len(), 32 * 32 * 4);
    }

    #[test]
    fn corners_transparent_center_opaque() {
        let px = render_bgra(32);
        assert_eq!(px[3], 0, "top-left corner must be transparent");
        let center = ((16 * 32 + 16) * 4) as usize;
        assert_eq!(px[center + 3], 255, "center must be opaque");
    }
}
