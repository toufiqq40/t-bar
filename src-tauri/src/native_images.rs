//! Lightweight GDI+ image decoding for native launcher tile artwork.
//!
//! GDI+ is used here as the Windows-native decoder for PNG/JPEG/BMP/ICO files;
//! all layout and UI interaction remain owned by the native launcher HWND.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::HDC;

const CACHE_LIMIT: usize = 48;

#[repr(C)]
struct GdiplusStartupInput {
    version: u32,
    debug_event_callback: *const c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[derive(Clone, Copy)]
struct CachedImage {
    image: usize,
    width: u32,
    height: u32,
    last_used: u64,
}

static TOKEN: OnceLock<usize> = OnceLock::new();
static CACHE: OnceLock<Mutex<HashMap<String, CachedImage>>> = OnceLock::new();
static USE_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(
        token: *mut usize,
        input: *const GdiplusStartupInput,
        output: *mut c_void,
    ) -> i32;
    fn GdipCreateFromHDC(hdc: HDC, graphics: *mut *mut c_void) -> i32;
    fn GdipDeleteGraphics(graphics: *mut c_void) -> i32;
    fn GdipLoadImageFromFile(filename: *const u16, image: *mut *mut c_void) -> i32;
    fn GdipGetImageWidth(image: *mut c_void, width: *mut u32) -> i32;
    fn GdipGetImageHeight(image: *mut c_void, height: *mut u32) -> i32;
    fn GdipDrawImageRectI(
        graphics: *mut c_void,
        image: *mut c_void,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> i32;
    fn GdipDisposeImage(image: *mut c_void) -> i32;
}

/// Initialize GDI+ once for the process. Failure is non-fatal; tiles retain
/// their text fallback if image decoding is unavailable.
pub fn initialize() -> bool {
    *TOKEN.get_or_init(|| unsafe {
        let input = GdiplusStartupInput {
            version: 1,
            debug_event_callback: std::ptr::null(),
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        };
        let mut token = 0usize;
        if GdiplusStartup(&mut token, &input, std::ptr::null_mut()) == 0 {
            token
        } else {
            0
        }
    }) != 0
}

/// Draw a cached, aspect-fitted game image. Returns false for an empty,
/// missing, unsupported, or corrupt image so the caller can paint its fallback.
pub unsafe fn draw(hdc: HDC, path: &str, target: &RECT) -> bool {
    if path.is_empty() || !initialize() {
        return false;
    }
    let Some(image) = image_for(path) else {
        return false;
    };
    let Some((x, y, width, height)) = fit_rect(
        target.left,
        target.top,
        target.right - target.left,
        target.bottom - target.top,
        image.width,
        image.height,
    ) else {
        return false;
    };

    let mut graphics = std::ptr::null_mut();
    if GdipCreateFromHDC(hdc, &mut graphics) != 0 || graphics.is_null() {
        return false;
    }
    let drawn = GdipDrawImageRectI(
        graphics,
        image.image as *mut c_void,
        x,
        y,
        width,
        height,
    ) == 0;
    GdipDeleteGraphics(graphics);
    drawn
}

unsafe fn image_for(path: &str) -> Option<CachedImage> {
    let file = std::fs::metadata(path).ok()?;
    if !file.is_file() || file.len() == 0 {
        return None;
    }
    let modified = file
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|time| time.as_nanos())
        .unwrap_or(0);
    let key = format!("{path}\u{1f}{}:{modified}", file.len());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().ok()?;
    let used = USE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(image) = cache.get_mut(&key) {
        image.last_used = used;
        return Some(*image);
    }

    let filename: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut raw_image = std::ptr::null_mut();
    if GdipLoadImageFromFile(filename.as_ptr(), &mut raw_image) != 0 || raw_image.is_null() {
        return None;
    }
    let mut width = 0;
    let mut height = 0;
    if GdipGetImageWidth(raw_image, &mut width) != 0
        || GdipGetImageHeight(raw_image, &mut height) != 0
        || width == 0
        || height == 0
        || width > 16_384
        || height > 16_384
    {
        GdipDisposeImage(raw_image);
        return None;
    }

    if cache.len() >= CACHE_LIMIT {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, image)| image.last_used)
            .map(|(key, _)| key.clone())
        {
            if let Some(evicted) = cache.remove(&oldest) {
                GdipDisposeImage(evicted.image as *mut c_void);
            }
        }
    }
    let image = CachedImage {
        image: raw_image as usize,
        width,
        height,
        last_used: used,
    };
    cache.insert(key, image);
    Some(image)
}

fn fit_rect(x: i32, y: i32, box_width: i32, box_height: i32, image_width: u32, image_height: u32) -> Option<(i32, i32, i32, i32)> {
    if box_width <= 0 || box_height <= 0 || image_width == 0 || image_height == 0 {
        return None;
    }
    let scale = (box_width as f64 / image_width as f64)
        .min(box_height as f64 / image_height as f64);
    let width = (image_width as f64 * scale).round().max(1.0) as i32;
    let height = (image_height as f64 * scale).round().max(1.0) as i32;
    Some((x + (box_width - width) / 2, y + (box_height - height) / 2, width, height))
}

#[cfg(test)]
mod tests {
    use super::fit_rect;

    #[test]
    fn image_fitting_preserves_aspect_ratio_and_centers_inside_tile_icon() {
        assert_eq!(fit_rect(10, 20, 44, 44, 88, 44), Some((10, 31, 44, 22)));
        assert_eq!(fit_rect(10, 20, 44, 44, 44, 88), Some((21, 20, 22, 44)));
        assert_eq!(fit_rect(10, 20, 44, 44, 44, 44), Some((10, 20, 44, 44)));
    }

    #[test]
    fn image_fitting_rejects_empty_dimensions() {
        assert_eq!(fit_rect(0, 0, 0, 20, 1, 1), None);
        assert_eq!(fit_rect(0, 0, 20, 20, 0, 1), None);
    }
}
