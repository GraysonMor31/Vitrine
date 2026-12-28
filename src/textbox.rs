//! Text laid out in a box: where the caret is, what a click hits, and drawing.

use windows::core::{Result, BOOL};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, D2D1_DRAW_TEXT_OPTIONS_NONE};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextLayout, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_HIT_TEST_METRICS,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows_numerics::Vector2;

use crate::draw::{fill, font};
use crate::glass::Bounds;

/// Lines of text from the top left, wrapped at `width` or not at all.
pub struct Lines {
    layout: IDWriteTextLayout,
}

impl Lines {
    pub fn new(
        dwrite: &IDWriteFactory,
        words: &str,
        size: f32,
        width: f32,
        wrap: bool,
    ) -> Result<Self> {
        let style = font(dwrite, size, DWRITE_FONT_WEIGHT_NORMAL)?;
        let wide: Vec<u16> = words.encode_utf16().collect();
        unsafe {
            style.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            style.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            style.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            Ok(Self { layout: dwrite.CreateTextLayout(&wide, &style, width, f32::MAX)? })
        }
    }

    pub fn height(&self) -> f32 {
        let mut metrics = DWRITE_TEXT_METRICS::default();
        let _ = unsafe { self.layout.GetMetrics(&mut metrics) };
        metrics.height
    }

    /// The thin rectangle of the caret before the UTF-16 unit `at`.
    pub fn caret(&self, at: u32) -> Bounds {
        let (mut x, mut y) = (0.0, 0.0);
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        let _ = unsafe { self.layout.HitTestTextPosition(at, false, &mut x, &mut y, &mut metrics) };
        Bounds { x, y, w: 1.0, h: metrics.height }
    }

    /// The UTF-16 position nearest a point.
    pub fn at(&self, x: f32, y: f32) -> u32 {
        let (mut trailing, mut inside) = (BOOL::default(), BOOL::default());
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        let asked =
            unsafe { self.layout.HitTestPoint(x, y, &mut trailing, &mut inside, &mut metrics) };
        if asked.is_err() {
            return 0;
        }
        let past = if trailing.as_bool() { metrics.length } else { 0 };
        metrics.textPosition + past
    }

    /// What to highlight for the units from `start` up to `end`.
    fn highlight(&self, start: u32, end: u32) -> Vec<Bounds> {
        if start == end {
            return Vec::new();
        }
        let mut count = 0;
        // The first call only says how many there are.
        let _ = unsafe {
            self.layout.HitTestTextRange(start, end - start, 0.0, 0.0, None, &mut count)
        };
        let mut parts = vec![DWRITE_HIT_TEST_METRICS::default(); count as usize];
        let filled = unsafe {
            self.layout.HitTestTextRange(start, end - start, 0.0, 0.0, Some(&mut parts), &mut count)
        };
        if filled.is_err() {
            return Vec::new();
        }
        parts
            .iter()
            .take(count as usize)
            .map(|p| Bounds { x: p.left, y: p.top, w: p.width, h: p.height })
            .collect()
    }

    /// Draws with its top left at `origin`, marking `selection`.
    pub fn draw(
        &self,
        target: &ID2D1RenderTarget,
        origin: (f32, f32),
        color: D2D1_COLOR_F,
        selection: Option<((u32, u32), D2D1_COLOR_F)>,
    ) -> Result<()> {
        if let Some(((start, end), mark)) = selection {
            for part in self.highlight(start, end) {
                let part = Bounds { x: origin.0 + part.x, y: origin.1 + part.y, ..part };
                fill(target, part, 0.0, mark)?;
            }
        }
        unsafe {
            let brush = target.CreateSolidColorBrush(&color, None)?;
            target.DrawTextLayout(
                Vector2 { X: origin.0, Y: origin.1 },
                &self.layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn lines(words: &str, width: f32, wrap: bool) -> Lines {
        Lines::new(&testing::dwrite(), words, 14.0, width, wrap).unwrap()
    }

    #[test]
    fn wrapped_words_take_more_than_one_line() {
        let words = "several words that cannot fit across a narrow box";
        let one = lines(words, 100.0, false).height();
        assert!(lines(words, 100.0, true).height() > one * 2.0);
        assert!((lines("two\nlines", 1000.0, false).height() - one * 2.0).abs() < 1.0);
    }

    #[test]
    fn a_click_finds_the_position_the_caret_was_drawn_at() {
        let box_ = lines("hello", 1000.0, false);
        assert_eq!(box_.caret(0).x, 0.0);
        for at in 0..=5 {
            let caret = box_.caret(at);
            assert_eq!(box_.at(caret.x + 0.1, caret.h / 2.0), at);
        }
        // Past the end of the words is the end of them.
        assert_eq!(box_.at(900.0, 5.0), 5);
    }

    #[test]
    fn only_a_selection_is_highlighted() {
        let box_ = lines("one\ntwo", 1000.0, false);
        assert!(box_.highlight(2, 2).is_empty());
        assert_eq!(box_.highlight(0, 3).len(), 1);
        assert!(box_.highlight(1, 6).len() >= 2);

        let wic = testing::wic();
        let canvas = testing::canvas(&wic, 100, 40);
        let color = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
        box_.draw(&canvas, (0.0, 0.0), color, Some(((1, 6), color))).unwrap();
        unsafe { canvas.EndDraw(None, None) }.unwrap();
    }
}
