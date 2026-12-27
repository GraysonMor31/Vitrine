//! Turns the shell's icon for any path into a Direct2D bitmap.

use windows::core::{Result, HSTRING};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap, ID2D1RenderTarget};
use windows::Win32::Graphics::Gdi::{DeleteObject, HPALETTE};
use windows::Win32::Graphics::Imaging::{
    GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeCustom, WICBitmapUsePremultipliedAlpha,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};

pub fn load(
    target: &ID2D1RenderTarget,
    wic: &IWICImagingFactory,
    path: &str,
    size: i32,
) -> Result<ID2D1Bitmap> {
    unsafe {
        let item: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let handle = item.GetImage(
            SIZE { cx: size, cy: size },
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
        )?;
        let copied =
            wic.CreateBitmapFromHBITMAP(handle, HPALETTE::default(), WICBitmapUsePremultipliedAlpha);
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
