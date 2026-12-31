//! The panel a pinned group opens above the taskbar: its apps, to open or to
//! switch to.

use std::collections::HashMap;

use windows::core::{w, Result};
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};

use crate::buttons::{click_action, Action};
use crate::draw::{fill, font, single_line, text};
use crate::flyout::Flyout;
use crate::glass::{draw_glass, draw_rim, Bounds, Renderer};
use crate::theme::Theme;
use crate::{icons, windows_list};

const CELL_W: f32 = 84.0;
const CELL_H: f32 = 72.0;
const PAD: f32 = 8.0;
/// The line naming the group.
const TITLE: f32 = 28.0;

/// One app of the group.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: String,
    /// Front-most first. Empty when it is not running.
    pub windows: Vec<isize>,
}

/// What a click on an app asks for.
#[derive(Debug, PartialEq)]
pub enum Pick {
    Open(String),
    Show(isize),
}

/// The size of the panel for `count` apps and where each goes. Four to a row,
/// and more once that would make it tall.
fn arrange(count: usize, s: f32) -> (f32, f32, Vec<Bounds>) {
    let square = (count as f32).sqrt().ceil() as usize;
    let columns = count.clamp(1, square.max(4));
    let rows = count.div_ceil(columns).max(1);
    let width = (columns as f32 * CELL_W + PAD * 2.0).max(CELL_W * 2.0) * s;
    let left = (width - columns as f32 * CELL_W * s) / 2.0;
    let cells = (0..count)
        .map(|at| Bounds {
            x: left + (at % columns) as f32 * CELL_W * s,
            y: (TITLE + (at / columns) as f32 * CELL_H) * s,
            w: CELL_W * s,
            h: CELL_H * s,
        })
        .collect();
    let height = (TITLE + rows as f32 * CELL_H + PAD) * s;
    (width, height, cells)
}

pub struct Folder {
    pub fly: Flyout,
    /// The group on show.
    pub name: String,
    entries: Vec<Entry>,
    cells: Vec<Bounds>,
    /// By path. `None` means no icon could be loaded.
    icons: HashMap<String, Option<ID2D1Bitmap>>,
    hover: Option<usize>,
}

impl Folder {
    pub fn new(renderer: &Renderer) -> Result<Self> {
        Ok(Self {
            fly: Flyout::new(renderer, w!("Vitrine Group"))?,
            name: String::new(),
            entries: Vec::new(),
            cells: Vec::new(),
            icons: HashMap::new(),
            hover: None,
        })
    }

    pub fn open(
        &mut self,
        centre: i32,
        name: String,
        entries: Vec<Entry>,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<()> {
        self.fly.prepare(centre);
        let (width, height, cells) = arrange(entries.len(), self.fly.scale);
        self.name = name;
        self.entries = entries;
        self.cells = cells;
        self.hover = None;
        self.icons.clear();
        self.fly.fit(width, height, theme)?;
        self.fly.open = true;
        self.render(renderer, theme)?;
        self.fly.show();
        Ok(())
    }

    pub fn close(&mut self) -> Result<()> {
        self.entries.clear();
        self.icons.clear();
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

    /// What a release at this point asks for. A running app is brought forward
    /// and never minimised: the panel was in front of it.
    pub fn pick(&self, x: f32, y: f32) -> Option<Pick> {
        let entry = self.entries.get(self.at(x, y)?)?;
        Some(match click_action(&entry.windows, windows_list::foreground()) {
            Action::Activate(window) | Action::Minimize(window) => Pick::Show(window),
            Action::Launch => Pick::Open(entry.path.clone()),
        })
    }

    fn render(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if !self.fly.open {
            return Ok(());
        }
        let s = self.fly.scale;
        let (panel, radius) = (self.fly.panel(), self.fly.radius());
        let heading = font(&renderer.dwrite, 12.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        let caption = font(&renderer.dwrite, 11.0 * s, DWRITE_FONT_WEIGHT_NORMAL)?;
        single_line(&renderer.dwrite, &heading)?;
        single_line(&renderer.dwrite, &caption)?;
        let Self { fly, name, entries, cells, icons, hover, .. } = self;
        let lit = hover.and_then(|at| cells.get(at).copied());
        fly.glass.lens(lit, 8.0 * s, theme.hover);
        fly.glass.draw(|target| {
            draw_glass(target, panel, radius, theme, s.max(1.0))?;
            let title = Bounds { x: PAD * s, y: 2.0 * s, w: panel.w - PAD * 2.0 * s, h: TITLE * s };
            text(target, name, &heading, title, theme.text)?;
            for (entry, cell) in entries.iter().zip(cells.iter()) {
                let edge = 32.0 * s;
                let spot = Bounds {
                    x: cell.x + (cell.w - edge) / 2.0,
                    y: cell.y + 10.0 * s,
                    w: edge,
                    h: edge,
                };
                let icon = icons.entry(entry.path.clone()).or_insert_with(|| {
                    let size = edge.ceil() as i32;
                    icons::load(target, &renderer.wic, &entry.path, size).ok()
                });
                match icon {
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
                if !entry.windows.is_empty() {
                    let mark = Bounds {
                        x: cell.x + cell.w / 2.0 - 3.0 * s,
                        y: cell.y + 44.0 * s,
                        w: 6.0 * s,
                        h: 3.0 * s,
                    };
                    fill(target, mark, 1.5 * s, theme.accent)?;
                }
                let words = Bounds {
                    x: cell.x + 4.0 * s,
                    y: cell.y + 48.0 * s,
                    w: cell.w - 8.0 * s,
                    h: 20.0 * s,
                };
                text(target, &entry.name, &caption, words, theme.text)?;
            }
            Ok(())
        })
    }
}

/// The panel is never shown, and nothing is opened.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn entry(name: &str, windows: &[isize]) -> Entry {
        Entry { name: name.into(), path: format!("C:\\{name}.exe"), windows: windows.to_vec() }
    }

    #[test]
    fn apps_go_four_to_a_row_until_that_is_tall() {
        let (width, one, cells) = arrange(1, 1.0);
        assert!(width == CELL_W * 2.0 && cells.len() == 1);
        let (_, two, cells) = arrange(5, 1.0);
        assert_eq!(two - one, CELL_H);
        assert_eq!((cells[4].x, cells[4].y), (cells[0].x, cells[0].y + CELL_H));
        let (_, _, cells) = arrange(30, 1.0);
        assert_eq!(cells[6].y, cells[0].y + CELL_H);
    }

    #[test]
    fn a_click_opens_an_app_or_brings_it_forward() {
        let mut panel = Folder::new(testing::renderer()).unwrap();
        panel.entries = vec![entry("a", &[]), entry("b", &[7, 8])];
        panel.cells = arrange(2, 1.0).2;
        let middle = |cell: Bounds| (cell.x + cell.w / 2.0, cell.y + cell.h / 2.0);
        let (x, y) = middle(panel.cells[0]);
        assert_eq!(panel.pick(x, y), Some(Pick::Open("C:\\a.exe".into())));
        let (x, y) = middle(panel.cells[1]);
        assert_eq!(panel.pick(x, y), Some(Pick::Show(7)));
        assert_eq!(panel.pick(0.0, 0.0), None);
    }

    #[test]
    #[ignore = "saves pictures to target/look"]
    fn look() {
        let renderer = testing::renderer();
        let theme = crate::theme::current(&crate::config::Config::default());
        let mut panel = Folder::new(renderer).unwrap();
        let apps = ["regedit.exe", "System32\\mspaint.exe", "System32\\cmd.exe", "explorer.exe"];
        panel.name = "Tools".into();
        panel.entries = apps
            .iter()
            .chain(&["System32\\notepad.exe"])
            .enumerate()
            .map(|(at, file)| Entry {
                name: file.rsplit('\\').next().unwrap_or(file).replace(".exe", ""),
                path: format!("C:\\Windows\\{file}"),
                windows: if at == 2 { vec![1] } else { Vec::new() },
            })
            .collect();
        panel.fly.scale = 1.0;
        let (width, height, cells) = arrange(panel.entries.len(), 1.0);
        panel.cells = cells;
        panel.fly.size = (width, height);
        panel.hover = Some(1);
        testing::look("group", (width, height), theme.solid_tint(209), 14.0, || {
            panel.fly.open = true;
            panel.render(renderer, &theme).unwrap();
        });
        panel.fly.open = false;
    }
}
