//! The panel behind the taskbar's caret: the icons of programs running in the
//! background, as Windows' hidden tray icons.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::core::{w, Result};
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR};
use windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_NORMAL;
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;

use crate::draw::{font, single_line, text};
use crate::flyout::Flyout;
use crate::glass::{draw_glass, draw_rim, Bounds, Renderer};
use crate::theme::Theme;
use crate::tray::{self, Click, Item};
use crate::icons;

const COLUMNS: usize = 5;
const CELL: f32 = 40.0;
const PAD: f32 = 8.0;
/// The line naming the icon under the pointer.
const NAME: f32 = 24.0;
/// Wide enough for a name even with one icon.
const NARROWEST: f32 = 200.0;

/// The size of the panel for `count` icons and where each goes.
fn arrange(count: usize, s: f32) -> (f32, f32, Vec<Bounds>) {
    let columns = count.clamp(1, COLUMNS);
    let rows = count.div_ceil(COLUMNS).max(1);
    let width = (columns as f32 * CELL + PAD * 2.0).max(NARROWEST) * s;
    let left = (width - columns as f32 * CELL * s) / 2.0;
    let cells = (0..count)
        .map(|at| Bounds {
            x: left + (at % COLUMNS) as f32 * CELL * s,
            y: PAD * s + (at / COLUMNS) as f32 * CELL * s,
            w: CELL * s,
            h: CELL * s,
        })
        .collect();
    let height = (rows as f32 * CELL + NAME + PAD * 2.0) * s;
    (width, height, cells)
}

pub struct Overflow {
    pub fly: Flyout,
    items: Vec<Item>,
    cells: Vec<Bounds>,
    /// By the picture's number. `None` could not be drawn.
    pictures: HashMap<u64, Option<ID2D1Bitmap>>,
    hover: Option<usize>,
    /// The icon last clicked and when, to tell a double click.
    clicked: Option<(u64, Instant)>,
}

impl Overflow {
    pub fn new(renderer: &Renderer) -> Result<Self> {
        Ok(Self {
            fly: Flyout::new(renderer, w!("Vitrine Tray"))?,
            items: Vec::new(),
            cells: Vec::new(),
            pictures: HashMap::new(),
            hover: None,
            clicked: None,
        })
    }

    pub fn open(&mut self, centre: i32, renderer: &Renderer, theme: &Theme) -> Result<()> {
        self.fly.prepare(centre);
        self.hover = None;
        self.clicked = None;
        self.read(tray::items(), theme)?;
        self.fly.open = true;
        self.render(renderer, theme)?;
        self.fly.show();
        Ok(())
    }

    fn read(&mut self, items: Vec<Item>, theme: &Theme) -> Result<()> {
        let (width, height, cells) = arrange(items.len(), self.fly.scale);
        self.pictures.retain(|serial, _| items.iter().any(|item| item.serial == *serial));
        self.hover = self.hover.filter(|&at| at < items.len());
        self.items = items;
        self.cells = cells;
        self.fly.fit(width, height, theme)
    }

    /// An icon was added, changed or taken away.
    pub fn refresh(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.fly.open {
            return Ok(());
        }
        self.read(tray::items(), theme)?;
        self.render(renderer, theme)
    }

    pub fn close(&mut self) -> Result<()> {
        self.items.clear();
        self.pictures.clear();
        self.fly.close()
    }

    pub fn dismiss(&mut self) -> Result<()> {
        self.fly.dismiss()?;
        self.close()
    }

    fn at(&self, x: f32, y: f32) -> Option<usize> {
        self.cells.iter().position(|cell| cell.contains(x, y))
    }

    pub fn pointer_moved(
        &mut self,
        x: f32,
        y: f32,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<()> {
        self.fly.track();
        self.fly.glass.glow(Some((x, y)), self.fly.scale, theme);
        let hover = self.at(x, y);
        if hover != self.hover {
            self.hover = hover;
            self.render(renderer, theme)?;
        }
        Ok(())
    }

    pub fn pointer_left(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        self.fly.left();
        self.hover = None;
        self.fly.glass.glow(None, self.fly.scale, theme);
        self.render(renderer, theme)
    }

    /// Which click a left release makes: the second of a quick pair on the same
    /// icon is a double click, as some programs open only on that.
    fn left(&mut self, serial: u64, now: Instant, within: Duration) -> Click {
        let again = self
            .clicked
            .is_some_and(|(last, when)| last == serial && now.duration_since(when) <= within);
        self.clicked = (!again).then_some((serial, now));
        if again {
            Click::Double
        } else {
            Click::Left
        }
    }

    /// Passes a click on to the program. The panel stays until the program
    /// takes the keyboard, which closes it.
    pub fn click(&mut self, x: f32, y: f32, right: bool) {
        let Some(at) = self.at(x, y) else { return };
        let click = if right {
            Click::Right
        } else {
            let within = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }));
            self.left(self.items[at].serial, Instant::now(), within)
        };
        tray::click(&self.items[at], click);
    }

    fn render(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.fly.open {
            return Ok(());
        }
        let s = self.fly.scale;
        let (panel, radius) = (self.fly.panel(), self.fly.radius());
        let style = font(&renderer.dwrite, 12.0 * s, DWRITE_FONT_WEIGHT_NORMAL)?;
        single_line(&renderer.dwrite, &style)?;
        let Self { fly, items, cells, pictures, hover, .. } = self;
        let name = match hover.and_then(|at| items.get(at)) {
            // A tip may go on for several lines; the first names it.
            Some(item) => item.tip.lines().next().unwrap_or_default(),
            None if items.is_empty() => "No background apps",
            None => "Background apps",
        };
        fly.glass.lens(hover.and_then(|at| cells.get(at).copied()), 8.0 * s, theme.hover);
        fly.glass.draw(|target| {
            draw_glass(target, panel, radius, theme, s.max(1.0))?;
            for (item, cell) in items.iter().zip(cells.iter()) {
                let edge = 20.0 * s;
                let spot = Bounds {
                    x: cell.x + (cell.w - edge) / 2.0,
                    y: cell.y + (cell.h - edge) / 2.0,
                    w: edge,
                    h: edge,
                };
                let picture = pictures.entry(item.serial).or_insert_with(|| {
                    icons::from_icon(target, &renderer.wic, item.picture.icon()).ok()
                });
                match picture {
                    Some(bitmap) => unsafe {
                        target.DrawBitmap(
                            &*bitmap,
                            Some(&spot.rect()),
                            1.0,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            None,
                        );
                    },
                    None => draw_rim(target, spot, edge / 4.0, theme.accent, s * 2.0)?,
                }
            }
            let words = Bounds {
                x: PAD * s,
                y: panel.h - (NAME + PAD / 2.0) * s,
                w: panel.w - PAD * 2.0 * s,
                h: NAME * s,
            };
            let color = if hover.is_some() { theme.text } else { theme.subtle };
            text(target, name, &style, words, color)
        })
    }
}

/// The panel is never shown, and no click is passed to a program.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn icons_go_five_to_a_row() {
        let (width, height, cells) = arrange(0, 1.0);
        assert!(cells.is_empty() && width == NARROWEST && height > NAME);
        let (_, one, _) = arrange(5, 1.0);
        let (_, two, cells) = arrange(6, 1.0);
        assert_eq!(two - one, CELL);
        assert_eq!((cells[5].x, cells[5].y), (cells[0].x, cells[0].y + CELL));
    }

    #[test]
    fn a_second_quick_click_on_an_icon_is_a_double_click() {
        let mut panel = Overflow::new(testing::renderer()).unwrap();
        let start = Instant::now();
        let within = Duration::from_millis(500);
        let soon = start + Duration::from_millis(100);
        assert_eq!(panel.left(1, start, within), Click::Left);
        assert_eq!(panel.left(1, soon, within), Click::Double);
        // A third starts again, as does another icon or a slow second click.
        assert_eq!(panel.left(1, soon, within), Click::Left);
        assert_eq!(panel.left(2, soon, within), Click::Left);
        assert_eq!(panel.left(2, soon + within * 2, within), Click::Left);
    }
}
