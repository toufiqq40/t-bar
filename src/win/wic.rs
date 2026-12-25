//! Decode PNG / JPG / ICO / BMP logos via WIC with `object-fit: cover` cropping and
//! circular premultiplied-BGRA output at `out_size` (keeps memory tiny: WIC crops and
//! scales BEFORE decoding into memory, never decoding a giant bitmap into RAM).

use std::path::Path;

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand, WICRect,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

struct ComGuard(bool);
impl ComGuard {
    fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok())
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}
use tbar::icon_png;

pub fn decode_circle_pbgra(path: &Path, out_size: u32) -> Result<Vec<u8>, String> {
    let _com = ComGuard::enter();
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        let decoder = factory
            .CreateDecoderFromFilename(PCWSTR(wide.as_ptr()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
            .map_err(|e| e.to_string())?;
        let frame = decoder.GetFrame(0).map_err(|e| e.to_string())?;
        let frame_src: IWICBitmapSource = frame.cast().map_err(|e| e.to_string())?;

        // Get source size for cover-crop (object-fit: cover maths).
        let (mut sw, mut sh) = (0u32, 0u32);
        frame_src.GetSize(&mut sw, &mut sh).map_err(|e| e.to_string())?;
        if sw == 0 || sh == 0 || out_size == 0 {
            return Err("image has zero size".to_string());
        }
        let (cx, cy, cw, ch) = icon_png::cover_crop(sw as f32, sh as f32, out_size as f32, out_size as f32);
        let x = (cx.floor().max(0.0) as i32).min((sw as i32).saturating_sub(1));
        let y = (cy.floor().max(0.0) as i32).min((sh as i32).saturating_sub(1));
        let wr = WICRect {
            X: x,
            Y: y,
            Width: (cw.round().max(1.0) as i32).min((sw as i32 - x).max(1)).max(1),
            Height: (ch.round().max(1.0) as i32).min((sh as i32 - y).max(1)).max(1),
        };

        let clipper = factory.CreateBitmapClipper().map_err(|e| e.to_string())?;
        clipper.Initialize(&frame_src, &wr as *const WICRect).map_err(|e| e.to_string())?;
        let clip_src: IWICBitmapSource = clipper.cast().map_err(|e| e.to_string())?;

        let conv = factory.CreateFormatConverter().map_err(|e| e.to_string())?;
        conv.Initialize(&clip_src, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
            .map_err(|e| e.to_string())?;
        let conv_src: IWICBitmapSource = conv.cast().map_err(|e| e.to_string())?;

        let scaler = factory.CreateBitmapScaler().map_err(|e| e.to_string())?;
        scaler.Initialize(&conv_src, out_size, out_size, WICBitmapInterpolationModeFant).map_err(|e| e.to_string())?;
        let scale_src: IWICBitmapSource = scaler.cast().map_err(|e| e.to_string())?;

        let mut buf = vec![0u8; (out_size as usize) * (out_size as usize) * 4];
        scale_src.CopyPixels(std::ptr::null(), out_size * 4, &mut buf).map_err(|e| e.to_string())?;
        Ok(icon_png::circle_alpha_on_pbgra(&buf, out_size))
    }
}
