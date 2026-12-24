//! 256x256 icon extraction from `.exe` files.
//!
//! 1. `IShellItemImageFactory::GetImage(256x256, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)` – the same
//!    high-resolution icon Explorer shows.
//! 2. Fallback: `ExtractAssociatedIconW` (classic 32x32 icon, scaled up smoothly).
//!
//! Both produce PNG bytes; pixel work lives in `tbar::icon_png` (unit-tested).

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, SIZE};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP,
    HGDIOBJ,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

// The generated binding types the path buffer as [u16; 128], but the API needs MAX_PATH (260):
// declare it ourselves with a raw pointer.
#[link(name = "shell32")]
extern "system" {
    fn ExtractAssociatedIconW(hinst: HINSTANCE, icon_path: *mut u16, icon_index: *mut u16) -> HICON;
}

use tbar::icon_png;

pub const ICON_SIZE: u32 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconSource {
    Shell,
    Fallback,
}

/// COM must be initialised on the calling thread for the shell factory.
struct ComGuard(bool);

impl ComGuard {
    fn new() -> Self {
        // S_OK / S_FALSE both need a matching CoUninitialize; RPC_E_CHANGED_MODE does not.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        ComGuard(hr.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// Best-effort extraction: shell first, classic icon second.
pub fn extract_png(exe: &Path) -> Result<(Vec<u8>, IconSource), String> {
    let _com = ComGuard::new();
    match shell_png(exe) {
        Ok(png) => Ok((png, IconSource::Shell)),
        Err(shell_err) => match fallback_png_inner(exe) {
            Ok(png) => Ok((png, IconSource::Fallback)),
            Err(fb_err) => Err(format!("shell: {shell_err}; fallback: {fb_err}")),
        },
    }
}

/// Fallback path on its own (used by the self-test).
pub fn extract_fallback_png(exe: &Path) -> Result<Vec<u8>, String> {
    let _com = ComGuard::new();
    fallback_png_inner(exe)
}

fn shell_png(exe: &Path) -> Result<Vec<u8>, String> {
    if !exe.is_file() {
        return Err(format!("file not found: {}", exe.display()));
    }
    unsafe {
        let w = wide(exe);
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).map_err(|e| e.to_string())?;
        let hbmp = factory
            .GetImage(SIZE { cx: ICON_SIZE as i32, cy: ICON_SIZE as i32 }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)
            .map_err(|e| e.to_string())?;
        let bitmap = hbitmap_to_bgra(hbmp);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        let (mut px, bw, bh) = bitmap?;
        icon_png::fix_missing_alpha(&mut px);
        icon_png::unpremultiply_if_premultiplied(&mut px);
        icon_png::bgra_to_icon_png(&px, bw, bh, ICON_SIZE)
    }
}

fn fallback_png_inner(exe: &Path) -> Result<Vec<u8>, String> {
    if !exe.is_file() {
        return Err(format!("file not found: {}", exe.display()));
    }
    unsafe {
        let mut path_buf = [0u16; 260];
        let w = wide(exe);
        if w.len() > path_buf.len() {
            return Err("path too long for ExtractAssociatedIconW".into());
        }
        path_buf[..w.len()].copy_from_slice(&w);
        let mut index: u16 = 0;
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let hicon = ExtractAssociatedIconW(HINSTANCE(hinst.0), path_buf.as_mut_ptr(), &mut index);
        if hicon.is_invalid() {
            return Err("no icon found".into());
        }
        let mut info = ICONINFO::default();
        let got = GetIconInfo(hicon, &mut info);
        let result = (|| {
            got.map_err(|e| e.to_string())?;
            if info.hbmColor.is_invalid() {
                return Err("monochrome icon".to_string());
            }
            let (mut color, cw, ch) = hbitmap_to_bgra(info.hbmColor)?;
            // Classic icons carry their transparency in a separate 1-bpp mask.
            if icon_png::fix_missing_alpha_with_mask_needed(&color) && !info.hbmMask.is_invalid() {
                if let Ok((mask, mw, mh)) = hbitmap_to_bgra(info.hbmMask) {
                    if (mw, mh) == (cw, ch) {
                        for (c, m) in color.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                            c[3] = if m[0] == 0 { 255 } else { 0 };
                        }
                    } else {
                        icon_png::fix_missing_alpha(&mut color);
                    }
                } else {
                    icon_png::fix_missing_alpha(&mut color);
                }
            }
            icon_png::bgra_to_icon_png(&color, cw, ch, ICON_SIZE)
        })();
        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
        }
        let _ = DestroyIcon(hicon);
        result
    }
}

/// Read any HBITMAP as top-down 32-bit BGRA.
unsafe fn hbitmap_to_bgra(h: HBITMAP) -> Result<(Vec<u8>, u32, u32), String> {
    let mut bm = BITMAP::default();
    if GetObjectW(HGDIOBJ(h.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut BITMAP as *mut c_void)) == 0 {
        return Err("GetObject failed".into());
    }
    let (w, hgt) = (bm.bmWidth, bm.bmHeight);
    if w <= 0 || hgt <= 0 || w > 4096 || hgt > 4096 {
        return Err(format!("unexpected bitmap size {w}x{hgt}"));
    }
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -hgt, // negative = top-down
        biPlanes: 1,
        biBitCount: 32,
        biCompression: 0, // BI_RGB
        ..Default::default()
    };
    let mut buf = vec![0u8; (w * hgt * 4) as usize];
    let hdc = GetDC(None);
    if hdc.is_invalid() {
        return Err("GetDC failed".into());
    }
    let lines = GetDIBits(hdc, h, 0, hgt as u32, Some(buf.as_mut_ptr() as *mut c_void), &mut bi, DIB_RGB_COLORS);
    ReleaseDC(None, hdc);
    if lines == 0 {
        return Err("GetDIBits failed".into());
    }
    Ok((buf, w as u32, hgt as u32))
}
