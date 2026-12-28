//! Text and shape helpers shared by the panels.

use windows::core::{w, Result};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{
    ID2D1RenderTarget, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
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

/// Windows' own symbols, such as play and pause, centred like [`font`].
pub fn symbols(dwrite: &IDWriteFactory, size: f32) -> Result<IDWriteTextFormat> {
    unsafe {
        let style = dwrite.CreateTextFormat(
            w!("Segoe Fluent Icons"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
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

/// Keeps `style` to one line, ending in an ellipsis where that does not fit.
pub fn single_line(dwrite: &IDWriteFactory, style: &IDWriteTextFormat) -> Result<()> {
    unsafe {
        style.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let sign = dwrite.CreateEllipsisTrimmingSign(style)?;
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            ..Default::default()
        };
        style.SetTrimming(&trimming, &sign)
    }
}

/// How wide `value` draws in `style`.
pub fn text_width(dwrite: &IDWriteFactory, value: &str, style: &IDWriteTextFormat) -> Result<f32> {
    let wide: Vec<u16> = value.encode_utf16().collect();
    let mut metrics = DWRITE_TEXT_METRICS::default();
    unsafe {
        dwrite.CreateTextLayout(&wide, style, f32::MAX, f32::MAX)?.GetMetrics(&mut metrics)?;
    }
    Ok(metrics.widthIncludingTrailingWhitespace)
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

/// Like [`text`], with emoji in their own colours.
pub fn colored(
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
            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
    Ok(())
}

pub fn fill(    target: &ID2D1RenderTarget,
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
