//! Laying out the box being typed in, and drawing the controls.

use windows::core::Result;
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, D2D1_ANTIALIAS_MODE_ALIASED};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
};

use crate::draw::{colored, fade, fill, font, single_line, symbols, text};
use crate::glass::{draw_rim, Bounds, Renderer};
use crate::textbox::Lines;
use crate::theme::Theme;

use super::pages::{Control, Look};
use super::{Act, Field, Tab, Tools, View, PAD};

/// The box last drawn, which is what clicks and arrow keys are measured in.
pub(super) struct Drawn {
    pub(super) field: Field,
    pub(super) area: Bounds,
    /// Where the words start, before any scrolling moved them.
    pub(super) origin: (f32, f32),
    pub(super) lines: Lines,
}

impl Tools {
    /// Lays out the box on show and moves it to keep the caret in sight.
    fn lay_out(&mut self, renderer: &Renderer, controls: &[Control]) -> Result<Option<Drawn>> {
        let Some((field, area)) = controls.iter().find_map(|c| match c.look {
            Look::Field(field) => Some((field, c.area)),
            _ => None,
        }) else {
            return Ok(None);
        };
        let s = self.scale;
        let wrap = field == Field::Notes;
        let pad = PAD * s;
        let room = (area.w - pad * 2.0, area.h - pad * 2.0);
        let editor = match field {
            Field::Task => &self.task,
            Field::Notes => &self.notes,
            Field::City => &self.new_city,
        };
        let width = if wrap { room.0 } else { 100_000.0 };
        let lines = Lines::new(&renderer.dwrite, editor.text(), 14.0 * s, width, wrap)?;
        let caret = lines.caret(editor.units(editor.caret()));
        let origin = if wrap {
            let max = (lines.height() - room.1).max(0.0);
            self.max_scroll = max;
            if self.follow {
                self.scroll = self.scroll.max(caret.y + caret.h - room.1).min(caret.y);
            }
            self.scroll = self.scroll.clamp(0.0, max);
            (area.x + pad, area.y + pad - self.scroll)
        } else {
            let left = (caret.x - room.0 + s).max(0.0);
            (area.x + pad - left, area.y + (area.h - caret.h) / 2.0)
        };
        Ok(Some(Drawn { field, area, origin, lines }))
    }

    /// Draws the view's controls with `paint`, which receives what draws them.
    /// Laying out comes first, since it may move the scroll.
    pub fn draw(
        &mut self,
        theme: &Theme,
        renderer: &Renderer,
        paint: impl FnOnce(&dyn Fn(&ID2D1RenderTarget) -> Result<()>) -> Result<()>,
    ) -> Result<()> {
        if self.view == View::Open && self.tab == Tab::Tasks {
            let rows = self.tasks.len() as f32 * 34.0 * self.scale;
            self.max_scroll = (rows - self.list_view().h).max(0.0);
            self.scroll = self.scroll.clamp(0.0, self.max_scroll);
        }
        let controls = self.controls();
        let drawn = self.lay_out(renderer, &controls)?;
        // Laying out may have moved the scroll, which the boxes do not.
        self.follow = false;

        let view = self.list_view();
        let painted = paint(&|target| {
            let brush = Paint { tools: self, target, renderer, theme, drawn: drawn.as_ref() };
            for control in controls.iter().filter(|c| !c.scrolls) {
                brush.control(control)?;
            }
            unsafe { target.PushAxisAlignedClip(&view.rect(), D2D1_ANTIALIAS_MODE_ALIASED) };
            let list = controls.iter().filter(|c| c.scrolls).try_for_each(|c| brush.control(c));
            // Popped even after a failure, or the next paint fails too.
            unsafe { target.PopAxisAlignedClip() };
            list
        });
        self.drawn = drawn;
        painted
    }
}

/// What every control is drawn with.
struct Paint<'a> {
    tools: &'a Tools,
    target: &'a ID2D1RenderTarget,
    renderer: &'a Renderer,
    theme: &'a Theme,
    drawn: Option<&'a Drawn>,
}

impl Paint<'_> {
    fn words(
        &self,
        value: &str,
        area: Bounds,
        size: f32,
        strong: bool,
        alignment: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
        color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    ) -> Result<()> {
        let weight =
            if strong { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        let style = font(&self.renderer.dwrite, size * self.tools.scale, weight)?;
        single_line(&self.renderer.dwrite, &style)?;
        unsafe { style.SetTextAlignment(alignment)? };
        text(self.target, value, &style, area, color)
    }

    fn control(&self, control: &Control) -> Result<()> {
        let Self { tools, target, renderer, theme, drawn } = *self;
        let s = tools.scale;
        let area = control.area;
        let hovered = control.act.is_some() && control.act == tools.hover;
        match &control.look {
            Look::Tab { glyph, selected } => {
                if *selected || hovered {
                    fill(target, area, 10.0 * s, theme.hover)?;
                }
                let style = symbols(&renderer.dwrite, 18.0 * s)?;
                let color = if *selected { theme.accent } else { theme.text };
                text(target, glyph, &style, area, color)
            }
            Look::Symbol(glyph) => {
                // A row's cross shows only while the row is pointed at.
                if let Some(Act::Remove(at)) = control.act {
                    if tools.hover != Some(Act::Check(at)) && tools.hover != control.act {
                        return Ok(());
                    }
                }
                if hovered {
                    fill(target, area, 7.0 * s, theme.hover)?;
                }
                let style = symbols(&renderer.dwrite, 11.0 * s)?;
                text(target, glyph, &style, area, theme.subtle)
            }
            Look::Label { words, size, strong, faint, centred } => {
                let alignment = if *centred {
                    DWRITE_TEXT_ALIGNMENT_CENTER
                } else {
                    DWRITE_TEXT_ALIGNMENT_LEADING
                };
                let color = if *faint { theme.subtle } else { theme.text };
                self.words(words, area, *size, *strong, alignment, color)
            }
            Look::Value(words) => {
                let alignment = DWRITE_TEXT_ALIGNMENT_TRAILING;
                self.words(words, area, 13.0, false, alignment, theme.text)
            }
            Look::Note(words) => {
                let lines = Lines::new(&renderer.dwrite, words, 12.0 * s, area.w, true)?;
                lines.draw(target, (area.x, area.y), theme.subtle, None)
            }
            Look::Emoji { symbol, size } => {
                let style = font(&renderer.dwrite, size * s, DWRITE_FONT_WEIGHT_NORMAL)?;
                colored(target, symbol, &style, area, theme.text)
            }
            Look::Button { label, selected } => {
                let base = if *selected { theme.accent } else { fade(theme.hover, 0.8) };
                fill(target, area, 8.0 * s, base)?;
                if hovered {
                    fill(target, area, 8.0 * s, theme.hover)?;
                }
                // What reads on top of the accent.
                let light = 0.299 * theme.accent.r
                    + 0.587 * theme.accent.g
                    + 0.114 * theme.accent.b
                    > 0.6;
                let mut color = theme.text;
                if *selected {
                    let shade = if light { 0.08 } else { 1.0 };
                    color.r = shade;
                    color.g = shade;
                    color.b = shade;
                    color.a = 1.0;
                }
                let alignment = DWRITE_TEXT_ALIGNMENT_CENTER;
                self.words(label, area, 13.0, false, alignment, color)
            }
            Look::Field(field) => {
                fill(target, area, 8.0 * s, fade(theme.hover, 0.7))?;
                let focused = tools.typing == Some(*field);
                if focused {
                    draw_rim(target, area, 8.0 * s, fade(theme.accent, 0.8), s)?;
                }
                let Some(drawn) = drawn else { return Ok(()) };
                let editor = match field {
                    Field::Task => &tools.task,
                    Field::Notes => &tools.notes,
                    Field::City => &tools.new_city,
                };
                let pad = PAD * s;
                let inner = Bounds {
                    x: drawn.area.x + pad - s,
                    y: drawn.area.y + s,
                    w: drawn.area.w - pad * 2.0 + 2.0 * s,
                    h: drawn.area.h - 2.0 * s,
                };
                unsafe {
                    target.PushAxisAlignedClip(&inner.rect(), D2D1_ANTIALIAS_MODE_ALIASED);
                }
                let written = (|| {
                    if editor.text().is_empty() {
                        let hint = match field {
                            Field::Task => "Add a task, then press Enter",
                            Field::Notes => "Write anything",
                            Field::City => "City",
                        };
                        let lines =
                            Lines::new(&renderer.dwrite, hint, 14.0 * s, inner.w, false)?;
                        lines.draw(target, drawn.origin, fade(theme.subtle, 0.6), None)?;
                    }
                    let (start, end) = editor.selection();
                    let marked = (editor.units(start), editor.units(end));
                    let mark = Some((marked, fade(theme.accent, 0.4)));
                    drawn.lines.draw(target, drawn.origin, theme.text, mark)?;
                    if focused {
                        let caret = drawn.lines.caret(editor.units(editor.caret()));
                        let caret = Bounds {
                            x: drawn.origin.0 + caret.x,
                            y: drawn.origin.1 + caret.y,
                            w: (1.5 * s).max(1.0),
                            h: caret.h,
                        };
                        fill(target, caret, 0.0, theme.text)?;
                    }
                    Ok::<_, windows::core::Error>(())
                })();
                unsafe { target.PopAxisAlignedClip() };
                written
            }
            Look::Check { done } => {
                if *done {
                    fill(target, area, 5.0 * s, theme.accent)?;
                    let style = symbols(&renderer.dwrite, 11.0 * s)?;
                    text(target, "\u{E73E}", &style, area, theme.text)
                } else {
                    draw_rim(target, area, 5.0 * s, theme.subtle, 1.5 * s)
                }
            }
            Look::Task { words, done } => {
                let row = match control.act {
                    Some(Act::Check(at)) => {
                        tools.hover == control.act || tools.hover == Some(Act::Remove(at))
                    }
                    _ => false,
                };
                if row {
                    fill(target, area, 8.0 * s, theme.hover)?;
                }
                let inside = Bounds { x: area.x + 32.0 * s, w: area.w - 66.0 * s, ..area };
                let color = if *done { fade(theme.subtle, 0.6) } else { theme.text };
                self.words(words, inside, 13.0, false, DWRITE_TEXT_ALIGNMENT_LEADING, color)
            }
            Look::Bar(done) => {
                fill(target, area, area.h / 2.0, fade(theme.subtle, 0.3))?;
                let part = Bounds { w: area.w * done.clamp(0.0, 1.0), ..area };
                fill(target, part, area.h / 2.0, theme.accent)
            }
        }
    }
}
