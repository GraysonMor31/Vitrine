//! Turns the shell's icon or thumbnail for a path into a Direct2D bitmap.

use windows::core::{Result, HSTRING};
use windows::Win32::Foundation::{GENERIC_READ, SIZE};
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap, ID2D1RenderTarget};
use windows::Win32::Graphics::Gdi::{DeleteObject, HPALETTE};
use windows::Win32::Graphics::Imaging::{
    GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapAlphaChannelOption,
    WICBitmapDitherTypeNone, WICBitmapIgnoreAlpha, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeCustom, WICBitmapUsePremultipliedAlpha, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_BIGGERSIZEOK,
    SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
};

pub fn load(
    target: &ID2D1RenderTarget,
    wic: &IWICImagingFactory,
    path: &str,
    size: i32,
) -> Result<ID2D1Bitmap> {
    let size = SIZE { cx: size, cy: size };
    let flags = SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK;
    image(target, wic, path, size, flags, WICBitmapUsePremultipliedAlpha)
}

/// A picture's preview. It may be larger than `size`, and has the picture's own
/// shape. Windows' thumbnail cache is quickest, but has nothing for some files,
/// such as those a cloud drive provides; then the picture itself is read.
pub fn thumbnail(
    target: &ID2D1RenderTarget,
    wic: &IWICImagingFactory,
    path: &str,
    size: SIZE,
) -> Result<ID2D1Bitmap> {
    let flags = SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK | SIIGBF_THUMBNAILONLY;
    // A preview is opaque, whatever its spare channel holds.
    image(target, wic, path, size, flags, WICBitmapIgnoreAlpha)
        .or_else(|_| decode(target, wic, path, size))
}

/// Reads a picture, scaled down as it is read to just cover `size`.
fn decode(
    target: &ID2D1RenderTarget,
    wic: &IWICImagingFactory,
    path: &str,
    size: SIZE,
) -> Result<ID2D1Bitmap> {
    unsafe {
        let decoder = wic.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        let scale = (size.cx as f32 / width.max(1) as f32)
            .max(size.cy as f32 / height.max(1) as f32)
            .min(1.0);
        let scaled = |side: u32| ((side as f32 * scale).ceil() as u32).max(1);
        let scaler = wic.CreateBitmapScaler()?;
        scaler.Initialize(&frame, scaled(width), scaled(height), WICBitmapInterpolationModeFant)?;

        let converter = wic.CreateFormatConverter()?;
        converter.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        target.CreateBitmapFromWicBitmap(&converter, None)
    }
}

fn image(
    target: &ID2D1RenderTarget,
    wic: &IWICImagingFactory,
    path: &str,
    size: SIZE,
    flags: SIIGBF,
    alpha: WICBitmapAlphaChannelOption,
) -> Result<ID2D1Bitmap> {
    unsafe {
        let item: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let handle = item.GetImage(size, flags)?;
        let copied = wic.CreateBitmapFromHBITMAP(handle, HPALETTE::default(), alpha);
        // WIC has its own copy now; free the GDI bitmap even if that failed.
        let _ = DeleteObject(handle.into());

        let converter = wic.CreateFormatConverter()?;
        converter.Initialize(
            &copied?,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        target.CreateBitmapFromWicBitmap(&converter, None)
    }
}
