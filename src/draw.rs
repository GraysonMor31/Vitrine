//! Text and shape helpers shared by the panels.

use windows::core::{w, Result};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{
    ID2D1RenderTarget, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER,
};

use crate::glass::Bounds;

pub fn fade(color: D2D1_COLOR_F, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a: color.a * alpha, ..color }
}

/// A font that centres its text in whatever box it is drawn into.
pub fn font(
    dwrite: &IDWriteFactory,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let style = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Display"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-us"),
        )?;
        style.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        style.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        Ok(style)
    }
}

pub fn text(
    target: &ID2D1RenderTarget,
    value: &str,
    style: &IDWriteTextFormat,
    area: Bounds,
    color: D2D1_COLOR_F,
) -> Result<()> {
    let wide: Vec<u16> = value.encode_utf16().collect();
    unsafe {
        let brush = target.CreateSolidColorBrush(&color, None)?;
        target.DrawText(
            &wide,
            style,
            &area.rect(),
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
    Ok(())
}

pub fn fill(
    target: &ID2D1RenderTarget,
    area: Bounds,
    radius: f32,
    color: D2D1_COLOR_F,
) -> Result<()> {
    let shape = D2D1_ROUNDED_RECT { rect: area.rect(), radiusX: radius, radiusY: radius };
    unsafe {
        let brush = target.CreateSolidColorBrush(&color, None)?;
        target.FillRoundedRectangle(&shape, &brush);
    }
    Ok(())
}
