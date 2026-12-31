//! Text and shape helpers shared by the panels.

use windows::core::{w, Result, PCWSTR};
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

/// The cut of Segoe UI Variable drawn for text of `size` pixels: open and
/// sturdy when small, tighter and finer when large.
fn face(size: f32) -> PCWSTR {
    if size < 12.5 {
        w!("Segoe UI Variable Small")
    } else if size < 24.0 {
        w!("Segoe UI Variable Text")
    } else {
        w!("Segoe UI Variable Display")
    }
}

/// A font that centres its text in whatever box it is drawn into.
pub fn font(
    dwrite: &IDWriteFactory,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let style = dwrite.CreateTextFormat(
            face(size),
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

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_LEADING;

    use super::*;
    use crate::testing;

    #[test]
    fn fading_scales_only_the_opacity() {
        let color = D2D1_COLOR_F { r: 0.2, g: 0.4, b: 0.6, a: 0.8 };
        let faded = fade(color, 0.5);
        assert_eq!((faded.r, faded.g, faded.b, faded.a), (0.2, 0.4, 0.6, 0.4));
    }

    #[test]
    fn longer_words_are_wider() {
        let dwrite = testing::dwrite();
        let style = font(&dwrite, 14.0, DWRITE_FONT_WEIGHT_NORMAL).unwrap();
        // Measured from the left, as every caller does: a centred line in a box
        // with no edge has no width DirectWrite can work out.
        unsafe { style.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING) }.unwrap();
        let width = |words| text_width(&dwrite, words, &style).unwrap();
        assert_eq!(width(""), 0.0);
        assert!(width("Vitrine") > width("Vit"));
        // Trailing spaces count, so a caret can sit after them.
        assert!(width("a ") > width("a"));
        symbols(&dwrite, 12.0).unwrap();
        single_line(&dwrite, &style).unwrap();
    }

    #[test]
    fn words_and_shapes_are_drawn() {
        let dwrite = testing::dwrite();
        let wic = testing::wic();
        let canvas = testing::canvas(&wic, 100, 40);
        let area = Bounds { x: 0.0, y: 0.0, w: 100.0, h: 40.0 };
        let color = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
        let style = font(&dwrite, 14.0, DWRITE_FONT_WEIGHT_NORMAL).unwrap();
        fill(&canvas, area, 8.0, color).unwrap();
        text(&canvas, "words", &style, area, color).unwrap();
        colored(&canvas, "\u{26C5}", &style, area, color).unwrap();
        unsafe { canvas.EndDraw(None, None) }.unwrap();
    }
}
