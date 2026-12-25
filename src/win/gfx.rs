//! GPU layer: one shared D3D11 + Direct2D + DirectWrite device, and a per-window
//! flip-model DXGI swap chain with a frame-latency waitable object.
//!
//! Frame pacing: the swap chain is created with `FRAME_LATENCY_WAITABLE_OBJECT` and
//! max latency 1. The render loop waits on that handle, draws, then calls
//! `Present(1, 0)` (vsync) -> exactly one frame per monitor refresh (144 fps on 144 Hz).

use windows::core::{w, Interface, Result};
use windows_numerics::Vector2;
use windows::Win32::Foundation::{CloseHandle, DXGI_STATUS_OCCLUDED, HANDLE, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

pub const SWAP_FLAGS: i32 = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0;

pub fn rgba(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a,
    }
}

pub fn pt(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

pub fn rect(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: l, top: t, right: r, bottom: b }
}

/// Text formats (device independent, shared by every window).
pub struct Fonts {
    pub brand: IDWriteTextFormat,
    pub h1: IDWriteTextFormat,
    pub body: IDWriteTextFormat,
    pub body_bold: IDWriteTextFormat,
    pub small: IDWriteTextFormat,
    pub pill: IDWriteTextFormat,
    pub btn: IDWriteTextFormat,
    pub card_btn: IDWriteTextFormat,
    pub icon_letter: IDWriteTextFormat,
    pub wrap: IDWriteTextFormat,
    pub input: IDWriteTextFormat,
    pub small_center: IDWriteTextFormat,
}

/// Device-wide objects; shared by the Launcher now and the Overlay Bar later.
pub struct Gfx {
    pub d3d: ID3D11Device,
    pub dxgi: IDXGIDevice,
    pub factory: IDXGIFactory2,
    pub d2d_device: ID2D1Device,
    pub dw: IDWriteFactory,
    pub fonts: Fonts,
}

fn make_format(
    dw: &IDWriteFactory,
    weight: DWRITE_FONT_WEIGHT,
    size: f32,
    align: DWRITE_TEXT_ALIGNMENT,
    trim: bool,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let f = dw.CreateTextFormat(w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"))?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        f.SetTextAlignment(align)?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        if trim {
            let t = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
            let _ = f.SetTrimming(&t, None);
        }
        Ok(f)
    }
}

impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
            let mut dev: Option<ID3D11Device> = None;
            let mut result = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                None,
            );
            if result.is_err() {
                // Software fallback (WARP) so the app still starts on odd GPUs / RDP sessions.
                result = D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    None,
                );
            }
            result?;
            let d3d = dev.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
            let dxgi: IDXGIDevice = d3d.cast()?;
            let adapter = dxgi.GetAdapter()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;

            let opts = D2D1_FACTORY_OPTIONS { debugLevel: D2D1_DEBUG_LEVEL_NONE };
            let d2d_factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&opts))?;
            let d2d_device = d2d_factory.CreateDevice(&dxgi)?;

            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let brand = make_format(&dw, DWRITE_FONT_WEIGHT_BOLD, 19.0, DWRITE_TEXT_ALIGNMENT_LEADING, true)?;
            let h1 = make_format(&dw, DWRITE_FONT_WEIGHT_SEMI_BOLD, 22.0, DWRITE_TEXT_ALIGNMENT_LEADING, true)?;
            let body = make_format(&dw, DWRITE_FONT_WEIGHT_NORMAL, 14.0, DWRITE_TEXT_ALIGNMENT_LEADING, true)?;
            let body_bold = make_format(&dw, DWRITE_FONT_WEIGHT_SEMI_BOLD, 14.0, DWRITE_TEXT_ALIGNMENT_LEADING, true)?;
            let small = make_format(&dw, DWRITE_FONT_WEIGHT_NORMAL, 12.5, DWRITE_TEXT_ALIGNMENT_LEADING, true)?;
            let pill = make_format(&dw, DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.0, DWRITE_TEXT_ALIGNMENT_CENTER, false)?;
            let btn = make_format(&dw, DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.5, DWRITE_TEXT_ALIGNMENT_CENTER, true)?;
            let card_btn = make_format(&dw, DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.0, DWRITE_TEXT_ALIGNMENT_CENTER, true)?;
            let icon_letter = make_format(&dw, DWRITE_FONT_WEIGHT_BOLD, 24.0, DWRITE_TEXT_ALIGNMENT_CENTER, false)?;
            let wrap = make_format(&dw, DWRITE_FONT_WEIGHT_NORMAL, 12.0, DWRITE_TEXT_ALIGNMENT_LEADING, false)?;
            wrap.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            wrap.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;

            let input = make_format(&dw, DWRITE_FONT_WEIGHT_NORMAL, 14.0, DWRITE_TEXT_ALIGNMENT_LEADING, false)?;
            let small_center = make_format(&dw, DWRITE_FONT_WEIGHT_BOLD, 11.0, DWRITE_TEXT_ALIGNMENT_CENTER, false)?;
            Ok(Self {
                d3d,
                dxgi,
                factory,
                d2d_device,
                dw,
                fonts: Fonts { brand, h1, body, body_bold, small, pill, btn, card_btn, icon_letter, wrap, input, small_center },
            })
        }
    }

    /// Give unused GPU memory back to the system (call when a window is hidden).
    pub fn trim(&self) {
        if let Ok(d3) = self.dxgi.cast::<IDXGIDevice3>() {
            unsafe { d3.Trim() };
        }
    }
}

/// Per-window render target: swap chain + Direct2D context + cached brushes.
/// Supports both opaque HWND swap chains (Main Launcher) and DirectComposition
/// premultiplied-alpha swap chains (Dynamic Island Overlay Bar).
pub struct Surface {
    swap: IDXGISwapChain2,
    pub ctx: ID2D1DeviceContext,
    target: Option<ID2D1Bitmap1>,
    waitable: HANDLE,
    _dcomp: Option<(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual)>,
    premultiplied: bool,
    pub solid: ID2D1SolidColorBrush,
    pub bg: ID2D1RadialGradientBrush,
    pub rgb: ID2D1LinearGradientBrush,
    pub rgb_card: ID2D1LinearGradientBrush,
    px: (u32, u32),
    dpi: f32,
    utf16_buf: std::cell::RefCell<Vec<u16>>,
}

impl Surface {
    fn build_from_swap(
        gfx: &Gfx,
        swap1: IDXGISwapChain1,
        dcomp: Option<(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual)>,
        premultiplied: bool,
        w: u32,
        h: u32,
        dpi: u32,
    ) -> Result<Self> {
        unsafe {
            let swap: IDXGISwapChain2 = swap1.cast()?;
            swap.SetMaximumFrameLatency(1)?;
            let waitable = swap.GetFrameLatencyWaitableObject();

            let ctx = gfx.d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let dpi = dpi as f32;
            ctx.SetDpi(dpi, dpi);

            let solid = ctx.CreateSolidColorBrush(&rgba(0xffffff, 1.0), None)?;

            let bg_stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: rgba(0x142038, 1.0) },
                D2D1_GRADIENT_STOP { position: 0.5, color: rgba(0x0b0f18, 1.0) },
                D2D1_GRADIENT_STOP { position: 1.0, color: rgba(0x070a10, 1.0) },
            ];
            let rt: ID2D1RenderTarget = ctx.cast()?;
            let bg_coll = rt.CreateGradientStopCollection(&bg_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            let bg = ctx.CreateRadialGradientBrush(
                &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: pt(0.0, 0.0), gradientOriginOffset: pt(0.0, 0.0), radiusX: 100.0, radiusY: 100.0 },
                None,
                &bg_coll,
            )?;

            let rgb_stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: rgba(0x00e5ff, 1.0) },
                D2D1_GRADIENT_STOP { position: 0.5, color: rgba(0x8b5cf6, 1.0) },
                D2D1_GRADIENT_STOP { position: 1.0, color: rgba(0xff2e93, 1.0) },
            ];
            let rgb_coll = rt.CreateGradientStopCollection(&rgb_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            let rgb = ctx.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: pt(0.0, 0.0), endPoint: pt(100.0, 0.0) },
                None,
                &rgb_coll,
            )?;

            let card_stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: rgba(0x00f0ff, 1.0) },
                D2D1_GRADIENT_STOP { position: 0.5, color: rgba(0x9b5cff, 1.0) },
                D2D1_GRADIENT_STOP { position: 1.0, color: rgba(0xff2e93, 1.0) },
            ];
            let ccoll = rt.CreateGradientStopCollection(&card_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            let rgb_card = ctx.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: pt(0.0, 0.0), endPoint: pt(100.0, 100.0) },
                None,
                &ccoll,
            )?;
            let mut s = Self { swap, ctx, target: None, waitable, _dcomp: dcomp, premultiplied, solid, bg, rgb, rgb_card, px: (w, h), dpi, utf16_buf: std::cell::RefCell::new(Vec::with_capacity(128)) };
            s.ensure_target()?;
            Ok(s)
        }
    }

    pub fn new(gfx: &Gfx, hwnd: HWND, w: u32, h: u32, dpi: u32) -> Result<Self> {
        unsafe {
            let (w, h) = (w.max(1), h.max(1));
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_NONE,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: SWAP_FLAGS as u32,
            };
            let swap1 = gfx.factory.CreateSwapChainForHwnd(&gfx.d3d, hwnd, &desc, None, None)?;
            let _ = gfx.factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
            Self::build_from_swap(gfx, swap1, None, false, w, h, dpi)
        }
    }

    /// Create a per-pixel transparent DirectComposition surface for the Overlay Bar.
    /// Window should have `WS_EX_NOREDIRECTIONBITMAP`.
    pub fn new_composition(gfx: &Gfx, hwnd: HWND, w: u32, h: u32, dpi: u32) -> Result<Self> {
        unsafe {
            let (w, h) = (w.max(1), h.max(1));
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: SWAP_FLAGS as u32,
            };
            let swap1 = gfx.factory.CreateSwapChainForComposition(&gfx.d3d, &desc, None)?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&gfx.dxgi)?;
            let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = dcomp.CreateVisual()?;
            visual.SetContent(&swap1)?;
            target.SetRoot(&visual)?;
            dcomp.Commit()?;
            Self::build_from_swap(gfx, swap1, Some((dcomp, target, visual)), true, w, h, dpi)
        }
    }

    pub fn set_dpi(&mut self, dpi: u32) {
        self.dpi = dpi.max(96) as f32;
        unsafe { self.ctx.SetDpi(self.dpi, self.dpi) };
        // Target bitmap carries a dpi too: rebuild it lazily.
        self.release_target();
    }

    /// Drop the back-buffer bitmap (frees GPU memory while the window is hidden).
    pub fn release_target(&mut self) {
        unsafe { self.ctx.SetTarget(None) };
        self.target = None;
    }

    fn ensure_target(&mut self) -> Result<()> {
        if self.target.is_some() {
            return Ok(());
        }
        unsafe {
            let surface: IDXGISurface = self.swap.GetBuffer(0)?;
            let alpha_mode = if self.premultiplied { D2D1_ALPHA_MODE_PREMULTIPLIED } else { D2D1_ALPHA_MODE_IGNORE };
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: alpha_mode },
                dpiX: self.dpi,
                dpiY: self.dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let bmp = self.ctx.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            self.ctx.SetTarget(&bmp);
            self.target = Some(bmp);
        }
        Ok(())
    }

    pub fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        let (w, h) = (w.max(1), h.max(1));
        if (w, h) == self.px && self.target.is_some() {
            return Ok(());
        }
        self.release_target();
        unsafe {
            self.swap.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(SWAP_FLAGS))?;
        }
        self.px = (w, h);
        self.ensure_target()
    }

    /// Start drawing. Size is returned in DIPs (logical pixels).
    pub fn begin(&mut self) -> Result<(f32, f32)> {
        self.ensure_target()?;
        unsafe {
            self.ctx.BeginDraw();
            let s = self.ctx.GetSize();
            Ok((s.width, s.height))
        }
    }

    /// Finish drawing and present with vsync. Returns `Ok(true)` if the window is occluded
    /// (Present returned immediately, so callers must not spin the frame loop).
    pub fn end_and_present(&mut self) -> Result<bool> {
        unsafe {
            if let Err(e) = self.ctx.EndDraw(None, None) {
                if e.code() == windows::Win32::Foundation::D2DERR_RECREATE_TARGET {
                    self.release_target();
                }
                return Err(e);
            }
            let hr = self.swap.Present(1, DXGI_PRESENT(0));
            if hr == DXGI_STATUS_OCCLUDED {
                return Ok(true);
            }
            if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
                self.release_target();
            }
            hr.ok()?;
            Ok(false)
        }
    }

    /// Wait for the swap chain's frame-latency handle OR any queued window message
    /// so input events wake immediately even during 144 Hz morph animations.
    pub fn wait_frame(&self, timeout_ms: u32) {
        if !self.waitable.is_invalid() {
            unsafe {
                let handles = [self.waitable];
                let _ = windows::Win32::UI::WindowsAndMessaging::MsgWaitForMultipleObjectsEx(
                    Some(&handles),
                    timeout_ms,
                    windows::Win32::UI::WindowsAndMessaging::QS_ALLINPUT,
                    windows::Win32::UI::WindowsAndMessaging::MWMO_INPUTAVAILABLE,
                );
            }
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            self.ctx.SetTarget(None);
            if !self.waitable.is_invalid() {
                let _ = CloseHandle(self.waitable);
            }
        }
    }
}

// ---- small drawing helpers -------------------------------------------------

impl Surface {
    pub fn fill_rrect(&self, r: D2D_RECT_F, radius: f32, color: D2D1_COLOR_F) {
        unsafe {
            self.solid.SetColor(&color);
            self.ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &self.solid);
        }
    }

    pub fn stroke_rrect(&self, r: D2D_RECT_F, radius: f32, color: D2D1_COLOR_F, width: f32) {
        unsafe {
            self.solid.SetColor(&color);
            self.ctx.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius },
                &self.solid,
                width,
                None,
            );
        }
    }

    pub fn fill_rect(&self, r: D2D_RECT_F, color: D2D1_COLOR_F) {
        unsafe {
            self.solid.SetColor(&color);
            self.ctx.FillRectangle(&r, &self.solid);
        }
    }

    pub fn fill_circle(&self, x: f32, y: f32, r: f32, color: D2D1_COLOR_F) {
        unsafe {
            self.solid.SetColor(&color);
            self.ctx.FillEllipse(&D2D1_ELLIPSE { point: pt(x, y), radiusX: r, radiusY: r }, &self.solid);
        }
    }

    pub fn text(&self, s: &str, fmt: &IDWriteTextFormat, r: D2D_RECT_F, color: D2D1_COLOR_F) {
        if let Ok(mut wide) = self.utf16_buf.try_borrow_mut() {
            wide.clear();
            wide.extend(s.encode_utf16());
            unsafe {
                self.solid.SetColor(&color);
                self.ctx.DrawText(&wide, fmt, &r, &self.solid, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        } else {
            let wide: Vec<u16> = s.encode_utf16().collect();
            unsafe {
                self.solid.SetColor(&color);
                self.ctx.DrawText(&wide, fmt, &r, &self.solid, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
    }
}


pub fn r4(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    rect(l, t, r, b)
}

impl Surface {
    /// Upload 128x128 premultiplied BGRA bytes as a drawable Direct2D bitmap.
    pub fn create_pm_bitmap(&self, premul_bgra: &[u8], w: u32, h: u32) -> Result<ID2D1Bitmap> {
        let pitch = w
            .checked_mul(4)
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
        let expected = (pitch as usize)
            .checked_mul(h as usize)
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
        if premul_bgra.len() < expected {
            return Err(windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG));
        }
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let bmp1 = self.ctx.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(premul_bgra.as_ptr() as *const std::ffi::c_void), pitch, &props)?;
            bmp1.cast()
        }
    }

    pub fn stroke_card_rgb(&self, r: [f32; 4], radius: f32, width: f32) {
        unsafe {
            self.rgb_card.SetStartPoint(pt(r[0], r[1]));
            self.rgb_card.SetEndPoint(pt(r[2], r[3]));
            self.ctx.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r4(r[0], r[1], r[2], r[3]), radiusX: radius, radiusY: radius }, &self.rgb_card, width, None);
        }
    }

    pub fn draw_bmp(&self, bmp: &ID2D1Bitmap, dest: [f32; 4]) {
        let d = r4(dest[0], dest[1], dest[2], dest[3]);
        unsafe {
            self.ctx.DrawBitmap(bmp, Some(&d as *const D2D_RECT_F), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
        }
    }

    /// Fill a pill/rounded rectangle with a horizontal gradient (#00e5ff -> #8b5cf6 -> #ff2e93).
    pub fn fill_rgb_circle(&self, x: f32, y: f32, rad: f32) {
        unsafe {
            self.rgb.SetStartPoint(pt(x - rad, y));
            self.rgb.SetEndPoint(pt(x + rad, y));
            self.ctx.FillEllipse(&D2D1_ELLIPSE { point: pt(x, y), radiusX: rad, radiusY: rad }, &self.rgb);
        }
    }

    // text measurement helpers live in launcher_view.rs (free functions on IDWriteFactory).
}
