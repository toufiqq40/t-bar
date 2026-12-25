//! Pure pixel helpers for icons: alpha repair, resize to a square canvas, PNG encoding and
//! the CSS `object-fit: cover` crop rectangle used when drawing logos.

/// If every alpha byte is 0 the source had no alpha channel (old 24/32-bit icons): make it opaque.
/// Returns true if it changed anything. Pixels are BGRA.
pub fn fix_missing_alpha(bgra: &mut [u8]) -> bool {
    if bgra.len() < 4 {
        return false;
    }
    if bgra.chunks_exact(4).all(|p| p[3] == 0) {
        for p in bgra.chunks_exact_mut(4) {
            p[3] = 255;
        }
        true
    } else {
        false
    }
}

/// True when no pixel has any alpha (so a separate mask is needed to know what is transparent).
pub fn fix_missing_alpha_with_mask_needed(bgra: &[u8]) -> bool {
    bgra.len() >= 4 && bgra.chunks_exact(4).all(|p| p[3] == 0)
}

/// Shell thumbnails come back premultiplied. A premultiplied pixel never has a colour channel
/// larger than alpha, so a single violation proves the data is straight alpha and we leave it alone.
/// Returns true if the buffer was un-premultiplied. Pixels are BGRA.
pub fn unpremultiply_if_premultiplied(bgra: &mut [u8]) -> bool {
    if bgra.len() < 4 {
        return false;
    }
    let straight = bgra.chunks_exact(4).any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]);
    if straight {
        return false;
    }
    for p in bgra.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = (((*c as u32) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    true
}

/// BGRA -> RGBA (channel swap only).
pub fn bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
    let mut out = bgra.to_vec();
    for p in out.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    out
}

/// Scale RGBA (straight alpha) to fit inside a `size`x`size` transparent square, centred,
/// keeping the aspect ratio. Interpolates in premultiplied space so edges do not get dark fringes.
pub fn fit_into_square(rgba: &[u8], w: u32, h: u32, size: u32) -> Vec<u8> {
    let Some(expected) = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)) else {
        return Vec::new();
    };
    let Some(out_len) = (size as usize).checked_mul(size as usize).and_then(|n| n.checked_mul(4)) else {
        return Vec::new();
    };
    if rgba.len() != expected {
        return vec![0u8; out_len];
    }
    if w == size && h == size {
        return rgba.to_vec();
    }
    let mut out = vec![0u8; out_len];
    if w == 0 || h == 0 || size == 0 {
        return out;
    }
    let fit = (size as f32 / w as f32).min(size as f32 / h as f32);
    let dw = ((w as f32 * fit).round() as u32).clamp(1, size);
    let dh = ((h as f32 * fit).round() as u32).clamp(1, size);
    let ox = (size - dw) / 2;
    let oy = (size - dh) / 2;

    let sample = |x: i32, y: i32| -> [f32; 4] {
        let x = x.clamp(0, w as i32 - 1) as u32;
        let y = y.clamp(0, h as i32 - 1) as u32;
        let i = ((y * w + x) * 4) as usize;
        let a = rgba[i + 3] as f32 / 255.0;
        [rgba[i] as f32 * a, rgba[i + 1] as f32 * a, rgba[i + 2] as f32 * a, a]
    };

    for dy in 0..dh {
        for dx in 0..dw {
            let sx = (dx as f32 + 0.5) * w as f32 / dw as f32 - 0.5;
            let sy = (dy as f32 + 0.5) * h as f32 / dh as f32 - 0.5;
            let (x0, y0) = (sx.floor(), sy.floor());
            let (fx, fy) = (sx - x0, sy - y0);
            let (x0, y0) = (x0 as i32, y0 as i32);
            let (p00, p10, p01, p11) = (sample(x0, y0), sample(x0 + 1, y0), sample(x0, y0 + 1), sample(x0 + 1, y0 + 1));
            let mut acc = [0f32; 4];
            for k in 0..4 {
                let top = p00[k] + (p10[k] - p00[k]) * fx;
                let bot = p01[k] + (p11[k] - p01[k]) * fx;
                acc[k] = top + (bot - top) * fy;
            }
            let i = (((oy + dy) * size + (ox + dx)) * 4) as usize;
            let a = acc[3];
            if a > 0.0001 {
                out[i] = (acc[0] / a).round().clamp(0.0, 255.0) as u8;
                out[i + 1] = (acc[1] / a).round().clamp(0.0, 255.0) as u8;
                out[i + 2] = (acc[2] / a).round().clamp(0.0, 255.0) as u8;
                out[i + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Encode straight-alpha RGBA as PNG.
pub fn encode_png(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let expected = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "image dimensions overflow".to_string())?;
    if rgba.len() != expected {
        return Err("pixel buffer does not match image size".into());
    }
    let mut out = Vec::with_capacity(rgba.len() / 4);
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Full pipeline for a BGRA bitmap from the shell: -> 256x256 PNG bytes.
pub fn bgra_to_icon_png(bgra: &[u8], w: u32, h: u32, size: u32) -> Result<Vec<u8>, String> {
    let expected = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "icon dimensions overflow".to_string())?;
    if w == 0 || h == 0 || bgra.len() != expected {
        return Err("icon bitmap is empty or malformed".into());
    }
    let rgba = bgra_to_rgba(bgra);
    let fitted = fit_into_square(&rgba, w, h, size);
    encode_png(&fitted, size, size)
}

/// Source rectangle `(x, y, w, h)` that must be drawn to completely fill a `dst_w`x`dst_h` box
/// without distortion – exactly CSS `object-fit: cover` (centred).
pub fn cover_crop(src_w: f32, src_h: f32, dst_w: f32, dst_h: f32) -> (f32, f32, f32, f32) {
    if src_w <= 0.0 || src_h <= 0.0 || dst_w <= 0.0 || dst_h <= 0.0 {
        return (0.0, 0.0, src_w.max(0.0), src_h.max(0.0));
    }
    let src_ratio = src_w / src_h;
    let dst_ratio = dst_w / dst_h;
    if src_ratio > dst_ratio {
        // source is wider: crop left/right
        let w = src_h * dst_ratio;
        ((src_w - w) / 2.0, 0.0, w, src_h)
    } else {
        let h = src_w / dst_ratio;
        (0.0, (src_h - h) / 2.0, src_w, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_alpha_becomes_opaque() {
        let mut px = vec![10, 20, 30, 0, 1, 2, 3, 0];
        assert!(fix_missing_alpha(&mut px));
        assert_eq!(px, vec![10, 20, 30, 255, 1, 2, 3, 255]);
        let mut keep = vec![10, 20, 30, 0, 1, 2, 3, 200];
        assert!(!fix_missing_alpha(&mut keep));
        assert_eq!(keep[3], 0);
    }

    #[test]
    fn mask_needed_only_when_no_alpha_at_all() {
        assert!(fix_missing_alpha_with_mask_needed(&[1, 2, 3, 0, 4, 5, 6, 0]));
        assert!(!fix_missing_alpha_with_mask_needed(&[1, 2, 3, 0, 4, 5, 6, 9]));
    }

    #[test]
    fn premultiplied_is_undone() {
        // 50% alpha, premultiplied colour 50 -> straight 100
        let mut px = vec![50, 50, 50, 128, 0, 0, 0, 0, 255, 255, 255, 255];
        assert!(unpremultiply_if_premultiplied(&mut px));
        assert!((px[0] as i32 - 100).abs() <= 1);
        assert_eq!(&px[4..8], &[0, 0, 0, 0]);
        assert_eq!(&px[8..12], &[255, 255, 255, 255]);
    }

    #[test]
    fn straight_alpha_is_left_alone() {
        // channel 200 > alpha 100 can only happen in straight alpha
        let mut px = vec![200, 10, 10, 100];
        let before = px.clone();
        assert!(!unpremultiply_if_premultiplied(&mut px));
        assert_eq!(px, before);
    }

    #[test]
    fn channel_swap() {
        assert_eq!(bgra_to_rgba(&[1, 2, 3, 4]), vec![3, 2, 1, 4]);
    }

    #[test]
    fn square_input_is_returned_unchanged() {
        let src = vec![7u8; 4 * 4 * 4];
        assert_eq!(fit_into_square(&src, 4, 4, 4), src);
    }

    #[test]
    fn small_icon_is_upscaled_and_keeps_colour() {
        // solid opaque red 32x32 -> 256x256 solid red, no transparent border
        let mut src = Vec::new();
        for _ in 0..32 * 32 {
            src.extend_from_slice(&[255, 0, 0, 255]);
        }
        let out = fit_into_square(&src, 32, 32, 256);
        assert_eq!(out.len(), 256 * 256 * 4);
        for &(x, y) in &[(0u32, 0u32), (255, 255), (128, 128), (0, 255)] {
            let i = ((y * 256 + x) * 4) as usize;
            assert_eq!(&out[i..i + 4], &[255, 0, 0, 255], "pixel {x},{y}");
        }
    }

    #[test]
    fn wide_image_is_letterboxed_and_centred() {
        let mut src = Vec::new();
        for _ in 0..64 * 32 {
            src.extend_from_slice(&[0, 255, 0, 255]);
        }
        let out = fit_into_square(&src, 64, 32, 64);
        // 64x32 into 64x64: content rows 16..48, rest transparent
        assert_eq!(out[((8 * 64 + 10) * 4 + 3) as usize], 0);
        assert_eq!(out[((56 * 64 + 10) * 4 + 3) as usize], 0);
        assert_eq!(out[((32 * 64 + 10) * 4 + 3) as usize], 255);
    }

    #[test]
    fn transparent_edges_do_not_bleed_dark_fringes() {
        // left half opaque white, right half fully transparent black
        let mut src = Vec::new();
        for _ in 0..8 {
            for x in 0..8 {
                if x < 4 {
                    src.extend_from_slice(&[255, 255, 255, 255]);
                } else {
                    src.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
        let out = fit_into_square(&src, 8, 8, 32);
        for p in out.chunks_exact(4) {
            if p[3] > 0 {
                assert!(p[0] >= 250, "semi-transparent pixels must stay white, got {}", p[0]);
            }
        }
    }

    #[test]
    fn png_is_256_square_and_decodes() {
        let mut bgra = Vec::new();
        for i in 0..48 * 48 {
            bgra.extend_from_slice(&[(i % 256) as u8, 40, 200, 255]);
        }
        let bytes = bgra_to_icon_png(&bgra, 48, 48, 256).unwrap();
        assert_eq!(&bytes[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        let dec = png::Decoder::new(std::io::Cursor::new(bytes));
        let mut reader = dec.read_info().unwrap();
        let info = reader.info();
        assert_eq!((info.width, info.height), (256, 256));
        let mut buf = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut buf).unwrap();
        assert_eq!(frame.color_type, png::ColorType::Rgba);
    }

    #[test]
    fn rejects_bad_buffers() {
        assert!(bgra_to_icon_png(&[0; 8], 4, 4, 256).is_err());
        assert!(bgra_to_icon_png(&[], 0, 0, 256).is_err());
        assert!(encode_png(&[0; 3], 1, 1).is_err());
    }

    #[test]
    fn cover_crop_matches_css_object_fit() {
        // wide source into square: crop sides
        assert_eq!(cover_crop(200.0, 100.0, 56.0, 56.0), (50.0, 0.0, 100.0, 100.0));
        // tall source into square: crop top/bottom
        assert_eq!(cover_crop(100.0, 200.0, 56.0, 56.0), (0.0, 50.0, 100.0, 100.0));
        // same ratio: whole image
        assert_eq!(cover_crop(256.0, 256.0, 60.0, 60.0), (0.0, 0.0, 256.0, 256.0));
        // degenerate input does not panic or produce NaN
        let r = cover_crop(0.0, 0.0, 10.0, 10.0);
        assert!(r.2 == 0.0 && r.3 == 0.0);
    }
}

/// Convert straight-alpha RGBA decoded by WIC into a `size`x`size` circular premultiplied
/// BGRA buffer (cover-crop, bilinear in premultiplied space, anti-aliased circular edge)
/// ready to upload straight to a Direct2D `ID2D1Bitmap1`.
pub fn circle_icon_premul_bgra(src_rgba: &[u8], w: u32, h: u32, size: u32) -> Vec<u8> {
    let Some(out_len) = (size as usize).checked_mul(size as usize).and_then(|n| n.checked_mul(4)) else {
        return Vec::new();
    };
    let mut out = vec![0u8; out_len];
    let Some(src_px) = (w as usize).checked_mul(h as usize) else {
        return out;
    };
    let Some(expected_src) = src_px.checked_mul(4) else {
        return out;
    };
    if w == 0 || h == 0 || size == 0 || src_rgba.len() != expected_src {
        return out;
    }
    let (cx, cy, cw, ch) = cover_crop(w as f32, h as f32, size as f32, size as f32);
    let radius = size as f32 / 2.0 - 0.3;

    // Sample premultiplied values on demand to avoid allocating a full src_px * 4 f32 buffer.
    let sample_pm = |x: i32, y: i32, ch_idx: usize| -> f32 {
        let xx = x.clamp(0, w as i32 - 1) as usize;
        let yy = y.clamp(0, h as i32 - 1) as usize;
        let idx = (yy * w as usize + xx) * 4;
        if ch_idx == 3 {
            src_rgba[idx + 3] as f32
        } else {
            let a = src_rgba[idx + 3] as f32 / 255.0;
            src_rgba[idx + ch_idx] as f32 * a
        }
    };

    for dy in 0..size {
        for dx in 0..size {
            let px = dx as f32 + 0.5;
            let py = dy as f32 + 0.5;
            let cover = (radius - ((px - size as f32 / 2.0).powi(2) + (py - size as f32 / 2.0).powi(2)).sqrt() + 0.5).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            let sx = cx + (dx as f32 + 0.5) * cw / size as f32 - 0.5;
            let sy = cy + (dy as f32 + 0.5) * ch / size as f32 - 0.5;
            let (x0, y0) = (sx.floor() as i32, sy.floor() as i32);
            let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
            let interp = |k: usize| -> f32 {
                let a = sample_pm(x0, y0, k);
                let b = sample_pm(x0 + 1, y0, k);
                let c = sample_pm(x0, y0 + 1, k);
                let d = sample_pm(x0 + 1, y0 + 1, k);
                (a + (b - a) * fx) * (1.0 - fy) + (c + (d - c) * fx) * fy
            };
            let pr = interp(0) * cover;
            let pg = interp(1) * cover;
            let pb = interp(2) * cover;
            let pa = interp(3) * cover;
            let i = ((dy * size + dx) * 4) as usize;
            out[i] = pb.round().clamp(0.0, 255.0) as u8; // B
            out[i + 1] = pg.round().clamp(0.0, 255.0) as u8; // G
            out[i + 2] = pr.round().clamp(0.0, 255.0) as u8; // R
            out[i + 3] = pa.round().clamp(0.0, 255.0) as u8; // A
        }
    }
    out
}

#[cfg(test)]
mod circle_tests {
    use super::*;

    #[test]
    fn solid_red_gives_circle_with_transparent_corners() {
        let mut src = Vec::new();
        for _ in 0..32 * 32 {
            src.extend_from_slice(&[255, 0, 0, 255]); // RGBA red
        }
        let out = circle_icon_premul_bgra(&src, 32, 32, 64);
        assert_eq!(out.len(), 64 * 64 * 4);
        assert_eq!(&out[0..4], &[0, 0, 0, 0], "top-left corner outside circle");
        let c = ((32 * 64) + 32) * 4;
        assert_eq!(&out[c..c + 4], &[0, 0, 255, 255], "BGRA red center");
    }

    #[test]
    fn wide_source_is_center_cropped_not_stretched() {
        // 64x32 image: left half blue (0,0,255), right half red (255,0,0)
        let mut src = Vec::new();
        for _y in 0..32 {
            for x in 0..64 {
                if x < 32 {
                    src.extend_from_slice(&[0, 0, 255, 255]);
                } else {
                    src.extend_from_slice(&[255, 0, 0, 255]);
                }
            }
        }
        let out = circle_icon_premul_bgra(&src, 64, 32, 64);
        // Cover crop takes the middle square [16..48] which straddles blue/red border at x=32 -> center is boundary.
        // So instead test left half of crop (x=20 inside square) is blue:
        let x20 = ((32 * 64) + 10) * 4;
        assert!(out[x20 + 2] < 40 && out[x20 + 0] > 180, "left of crop should be blue");
    }
}

/// WIC `32bppPBGRA` gives premultiplied BGRA; convert to straight-alpha RGBA for resizing.
pub fn pbgra_to_rgba_straight(pbgra: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pbgra.len());
    for p in pbgra.chunks_exact(4) {
        let a = p[3] as u32;
        if a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let r = ((p[2] as u32 * 255 + a / 2) / a).min(255) as u8;
            let g = ((p[1] as u32 * 255 + a / 2) / a).min(255) as u8;
            let b = ((p[0] as u32 * 255 + a / 2) / a).min(255) as u8;
            out.extend_from_slice(&[r, g, b, p[3]]);
        }
    }
    out
}

#[cfg(test)]
mod pbgra_tests {
    use super::*;

    #[test]
    fn converts_premul_bgra_to_straight_rgba() {
        // 50% alpha red premultiplied: B=0,G=0,R=128,A=128 -> straight R~255, G=0, B=0
        let out = pbgra_to_rgba_straight(&[0, 0, 128, 128, 0, 0, 0, 0]);
        assert!((out[0] as i32 - 255).abs() <= 1);
        assert_eq!(out[3], 128);
        assert_eq!(&out[4..8], &[0, 0, 0, 0]);
    }
}

/// Apply a smooth circular alpha mask to premultiplied BGRA pixels (from WIC 32bppPBGRA).
pub fn circle_alpha_on_pbgra(pbgra: &[u8], size: u32) -> Vec<u8> {
    let target = match (size as usize).checked_mul(size as usize).and_then(|n| n.checked_mul(4)) {
        Some(n) => n,
        None => return Vec::new(),
    };
    let mut out = pbgra.to_vec();
    out.truncate(target);
    if out.len() < target {
        out.resize(target, 0);
    }
    let half = size as f32 / 2.0;
    let radius = half - 0.3;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 + 0.5 - half;
            let dy = y as f32 + 0.5 - half;
            let dist_sq = dx * dx + dy * dy;
            let inner = radius - 0.5;
            if dist_sq <= inner * inner {
                continue;
            }
            let outer = radius + 0.5;
            let i = ((y * size + x) * 4) as usize;
            if dist_sq >= outer * outer {
                out[i] = 0;
                out[i + 1] = 0;
                out[i + 2] = 0;
                out[i + 3] = 0;
                continue;
            }
            let cover = (radius - dist_sq.sqrt() + 0.5).clamp(0.0, 1.0);
            for c in 0..4 {
                out[i + c] = (out[i + c] as f32 * cover).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod circle_pm_tests {
    use super::*;

    #[test]
    fn premultiplied_circle_mask_works() {
        // 4x4 all opaque white PBGRA (255,255,255,255)
        let src = vec![255u8; 4 * 4 * 4];
        let out = circle_alpha_on_pbgra(&src, 4);
        assert!(out[3] > 0); // near corner of 4x4 circle (anti-aliased)
        // with 1 alpha everywhere it scales proportionally
        let src2 = vec![20u8; 8 * 8 * 4];
        let o2 = circle_alpha_on_pbgra(&src2, 8);
        for p in o2.chunks_exact(4) {
            assert_eq!(p[0], p[3], "premultiplied invariant B==A for solid grey");
        }
    }
}
