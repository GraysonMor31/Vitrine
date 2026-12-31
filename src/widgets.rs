//! The media player and the system figures, as the taskbar and dock draw them,
//! and the player as the island does. Sizes are in units: each panel says how
//! many pixels one is.

use std::sync::Arc;

use windows::core::Result;
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1RenderTarget, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING,
};

use crate::draw::{fade, fill, font, single_line, symbols, text};
use crate::feed::Snapshot;
use crate::glass::{Bounds, Renderer};
use crate::media::NowPlaying;
use crate::stats;
use crate::theme::Theme;
use crate::icons;

pub const MEDIA_WIDTH: f32 = 290.0;
pub const STATS_WIDTH: f32 = 236.0;
/// The height both are drawn for.
pub const HEIGHT: f32 = 40.0;

const BUTTON: f32 = 28.0;

pub mod glyph {
    pub const PREVIOUS: &str = "\u{E892}";
    pub const PLAY: &str = "\u{E768}";
    pub const PAUSE: &str = "\u{E769}";
    pub const NEXT: &str = "\u{E893}";
    pub const MUSIC: &str = "\u{E8D6}";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Previous,
    PlayPause,
    Next,
    /// The cover and the names, which bring the player up.
    Open,
}

struct Parts {
    art: Bounds,
    words: Bounds,
    buttons: [(Button, Bounds); 3],
}

/// Where the pieces of the player go in `area`, with `u` pixels to a unit.
fn parts(area: Bounds, u: f32) -> Parts {
    let edge = (area.h - 6.0 * u).max(0.0);
    let art =
        Bounds { x: area.x + 3.0 * u, y: area.y + (area.h - edge) / 2.0, w: edge, h: edge };
    let side = (BUTTON * u).min(area.h);
    let first = area.x + area.w - 3.0 * side - 3.0 * u;
    let button = |at: f32| Bounds {
        x: first + at * side,
        y: area.y + (area.h - side) / 2.0,
        w: side,
        h: side,
    };
    let left = art.x + art.w + 9.0 * u;
    let words = Bounds { x: left, y: area.y, w: (first - left - 4.0 * u).max(0.0), h: area.h };
    let buttons =
        [(Button::Previous, button(0.0)), (Button::PlayPause, button(1.0)), (Button::Next, button(2.0))];
    Parts { art, words, buttons }
}

/// Which part of the player is at a point inside it.
pub fn media_hit(area: Bounds, u: f32, x: f32, y: f32) -> Option<Button> {
    if !area.contains(x, y) {
        return None;
    }
    let parts = parts(area, u);
    let button = parts.buttons.iter().find(|(_, spot)| spot.contains(x, y));
    Some(button.map_or(Button::Open, |(button, _)| *button))
}

/// The cover last decoded, by the bytes and size it came from.
#[derive(Default)]
pub struct Cover {
    of: Option<(Arc<Vec<u8>>, u32)>,
    bitmap: Option<ID2D1Bitmap>,
}

impl Cover {
    fn get(
        &mut self,
        target: &ID2D1RenderTarget,
        renderer: &Renderer,
        art: &Arc<Vec<u8>>,
        size: u32,
    ) -> Option<&ID2D1Bitmap> {
        let same = self.of.as_ref().is_some_and(|(of, at)| Arc::ptr_eq(of, art) && *at == size);
        if !same {
            self.of = Some((Arc::clone(art), size));
            self.bitmap = icons::square(target, &renderer.wic, art, size).ok();
        }
        self.bitmap.as_ref()
    }
}

/// What a click on a bar asks for, beyond what the bar does itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Done,
    Start,
    Media(Button),
    Stats,
    /// The caret, for the background apps.
    Tray,
    /// The network and sound symbols.
    Quick,
    /// A pinned group, by its place among the buttons.
    Group(usize),
}

/// What a bar's widgets are showing.
#[derive(Default)]
pub struct Shown {
    pub want_stats: bool,
    pub want_media: bool,
    pub latest: Snapshot,
    pub cover: Cover,
}

/// What a new snapshot asks of a bar.
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Nothing,
    Repaint,
    /// The player has come or gone, so things move.
    Layout,
}

impl Shown {
    pub fn playing(&self) -> Option<&NowPlaying> {
        self.latest.playing.as_ref().filter(|_| self.want_media)
    }

    /// The widths the player and the figures take with `u` pixels to a unit,
    /// 0 for one not shown.
    pub fn widths(&self, u: f32) -> [f32; 2] {
        let width = |shown: bool, units: f32| if shown { units * u } else { 0.0 };
        [
            width(self.playing().is_some(), MEDIA_WIDTH),
            width(self.want_stats, STATS_WIDTH),
        ]
    }

    pub fn take(&mut self, latest: Snapshot) -> Change {
        let had = self.playing().is_some();
        let figures = self.want_stats && latest.stats != self.latest.stats;
        let player = self.want_media && latest.playing != self.latest.playing;
        self.latest = latest;
        if had != self.playing().is_some() {
            Change::Layout
        } else if figures || player {
            Change::Repaint
        } else {
            Change::Nothing
        }
    }
}

/// What a panel needs to paint the widgets.
pub struct Painter<'a> {
    pub target: &'a ID2D1RenderTarget,
    pub renderer: &'a Renderer,
    pub theme: &'a Theme,
    /// Pixels to a unit.
    pub u: f32,
}

impl Painter<'_> {
    pub fn media(
        &self,
        area: Bounds,
        playing: &NowPlaying,
        hover: Option<Button>,
        cover: &mut Cover,
    ) -> Result<()> {
        let Self { target, renderer, theme, u } = *self;
        let dwrite = &renderer.dwrite;
        let parts = parts(area, u);
        if hover == Some(Button::Open) {
            let w = parts.words.x + parts.words.w - area.x;
            fill(target, Bounds { w, ..area }, 8.0 * u, theme.hover)?;
        }

        self.art(parts.art, playing, cover, 1.0)?;

        let line = |size: f32, weight| {
            let style = font(dwrite, size * u, weight)?;
            single_line(dwrite, &style)?;
            unsafe { style.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)? };
            Ok::<_, windows::core::Error>(style)
        };
        let words = parts.words;
        let half = words.h / 2.0;
        if playing.artist.is_empty() {
            let style = line(12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            text(target, &playing.title, &style, words, theme.text)?;
        } else {
            let style = line(12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let top = Bounds { y: words.y + 2.0 * u, h: half - 1.0 * u, ..words };
            text(target, &playing.title, &style, top, theme.text)?;
            let style = line(11.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            let bottom = Bounds { y: words.y + half - 1.0 * u, h: half - 1.0 * u, ..words };
            text(target, &playing.artist, &style, bottom, theme.subtle)?;
        }

        let symbol = symbols(dwrite, 13.0 * u)?;
        for (button, spot) in parts.buttons {
            let (mark, usable) = match button {
                Button::Previous => (glyph::PREVIOUS, playing.can_previous),
                Button::Next => (glyph::NEXT, playing.can_next),
                _ if playing.playing => (glyph::PAUSE, true),
                _ => (glyph::PLAY, true),
            };
            if usable && hover == Some(button) {
                fill(target, spot, 6.0 * u, theme.hover)?;
            }
            let color = if usable { theme.text } else { fade(theme.subtle, 0.4) };
            text(target, mark, &symbol, spot, color)?;
        }
        Ok(())
    }

    /// The cover in `area`, or a note where the player gives none.
    pub fn art(
        &self,
        area: Bounds,
        playing: &NowPlaying,
        cover: &mut Cover,
        alpha: f32,
    ) -> Result<()> {
        let Self { target, renderer, theme, u } = *self;
        let size = area.w.ceil() as u32;
        let bitmap = playing.art.as_ref().and_then(|bytes| cover.get(target, renderer, bytes, size));
        match bitmap {
            Some(bitmap) => unsafe {
                target.DrawBitmap(
                    bitmap,
                    Some(&area.rect()),
                    alpha,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            },
            None => {
                fill(target, area, 6.0 * u, fade(theme.hover, alpha))?;
                let symbol = symbols(&renderer.dwrite, area.h * 0.45)?;
                text(target, glyph::MUSIC, &symbol, area, fade(theme.subtle, alpha))?;
            }
        }
        Ok(())
    }

    /// Three columns of two lines: processors, memory and network.
    pub fn stats(&self, area: Bounds, latest: &Snapshot, hover: bool) -> Result<()> {
        let Self { target, renderer, theme, u } = *self;
        if hover {
            fill(target, area, 8.0 * u, theme.hover)?;
        }
        let dwrite = &renderer.dwrite;
        let style = |alignment| {
            let style = font(dwrite, 11.0 * u, DWRITE_FONT_WEIGHT_NORMAL)?;
            single_line(dwrite, &style)?;
            unsafe { style.SetTextAlignment(alignment)? };
            Ok::<_, windows::core::Error>(style)
        };
        let label = style(DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let value = style(DWRITE_TEXT_ALIGNMENT_TRAILING)?;

        let now = &latest.stats;
        let percent = |value: f32| format!("{value:.0}%");
        let columns = [
            (
                58.0,
                [
                    ("CPU", percent(now.cpu)),
                    ("GPU", now.gpu.map_or_else(|| "–".to_string(), percent)),
                ],
            ),
            (
                76.0,
                [
                    ("RAM", percent(now.memory)),
                    ("VRAM", now.video_memory.map_or_else(|| "–".to_string(), stats::size)),
                ],
            ),
            (70.0, [("↓", stats::rate(now.down)), ("↑", stats::rate(now.up))]),
        ];
        let gap = 10.0;
        let mut x = area.x + 8.0 * u;
        let half = (area.h - 4.0 * u) / 2.0;
        for (width, rows) in columns {
            for (row, (name, figure)) in rows.into_iter().enumerate() {
                let cell = Bounds {
                    x,
                    y: area.y + 2.0 * u + row as f32 * half,
                    w: width * u,
                    h: half,
                };
                text(target, name, &label, cell, theme.subtle)?;
                text(target, &figure, &value, cell, theme.text)?;
            }
            x += (width + gap) * u;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_shown_asks_for_a_repaint() {
        let mut shown = Shown { want_media: true, ..Default::default() };
        let mut next = Snapshot::default();
        next.stats.cpu = 50.0;
        // The figures are off.
        assert_eq!(shown.take(next.clone()), Change::Nothing);
        next.playing = Some(NowPlaying {
            app: "player".into(),
            title: "song".into(),
            artist: String::new(),
            playing: true,
            can_previous: false,
            can_next: true,
            art: None,
        });
        assert_eq!(shown.take(next.clone()), Change::Layout);
        assert_eq!(shown.widths(2.0), [MEDIA_WIDTH * 2.0, 0.0]);
        next.playing.as_mut().unwrap().playing = false;
        assert_eq!(shown.take(next.clone()), Change::Repaint);
        assert_eq!(shown.take(next), Change::Nothing);
    }

    #[test]
    fn the_player_is_hit_by_its_parts() {
        let area = Bounds { x: 100.0, y: 0.0, w: MEDIA_WIDTH, h: HEIGHT };
        let hit = |x| media_hit(area, 1.0, x, 20.0);
        assert_eq!(hit(110.0), Some(Button::Open));
        assert_eq!(hit(area.x + area.w - 10.0), Some(Button::Next));
        assert_eq!(hit(area.x + area.w - 40.0), Some(Button::PlayPause));
        assert_eq!(hit(area.x + area.w - 70.0), Some(Button::Previous));
        assert_eq!(hit(50.0), None);
    }
}
