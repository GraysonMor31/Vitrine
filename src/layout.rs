//! Dock, taskbar and Start menu geometry. No Windows calls.

/// A rectangle in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Bounds {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// Something clickable on the taskbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Start,
    App(usize),
    Media,
    Stats,
    /// The caret that shows the background apps.
    Tray,
    QuickSettings,
    Clock,
}

/// Where Start and the apps sit on the taskbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Center,
    Left,
}

impl Align {
    /// As written in the settings.
    pub fn name(self) -> &'static str {
        match self {
            Self::Center => "center",
            Self::Left => "left",
        }
    }
}

/// A piece of the taskbar that can be moved among the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    /// The media player.
    Media,
    /// The system figures.
    Stats,
    /// Start and the apps.
    Apps,
    /// The caret, the network and sound symbols and the clock.
    System,
}

/// The pieces, from left to right.
pub type Order = [Section; 4];

impl Section {
    /// As written in the settings.
    fn name(self) -> &'static str {
        match self {
            Self::Media => "media",
            Self::Stats => "stats",
            Self::Apps => "apps",
            Self::System => "system",
        }
    }
}

/// The order until one is chosen: the player and the figures take the left when
/// the apps are centred, and sit beside the system items when they are not.
pub fn usual_order(align: Align) -> Order {
    use Section::{Apps, Media, Stats, System};
    match align {
        Align::Center => [Media, Stats, Apps, System],
        Align::Left => [Apps, Media, Stats, System],
    }
}

/// As written in the settings.
pub fn order_text(order: Order) -> String {
    order.map(Section::name).join(", ")
}

/// Every piece once, or nothing.
pub fn parse_order(text: &str) -> Option<Order> {
    let all = usual_order(Align::Center);
    let named = |name: &str| all.into_iter().find(|section| section.name() == name.trim());
    let order: Vec<Section> = text.split(',').map(named).collect::<Option<_>>()?;
    let order = Order::try_from(order).ok()?;
    all.iter().all(|section| order.contains(section)).then_some(order)
}

#[derive(Debug)]
pub struct BarLayout {
    pub start: Bounds,
    pub apps: Vec<Bounds>,
    /// Absent when not wanted or there is no room.
    pub media: Option<Bounds>,
    pub stats: Option<Bounds>,
    pub tray: Bounds,
    pub quick: Bounds,
    pub clock: Bounds,
    /// The pieces of glass the items sit on, with the desktop between them.
    pub panels: Vec<Bounds>,
    /// Which section each of those is, from left to right.
    pub sections: Vec<Section>,
}

impl BarLayout {
    /// Each kind of thing has its own piece of glass, in the order given. Those
    /// before the apps gather at the left and those after them at the right.
    /// The apps sit in the middle of the bar, or straight after what is before
    /// them. App buttons narrow when there are too many to fit. `widgets` are
    /// the widths asked for by the player and the figures, 0 for none; a narrow
    /// bar does without them.
    pub fn new(
        width: f32,
        height: f32,
        count: usize,
        scale: f32,
        align: Align,
        order: Order,
        widgets: [f32; 2],
    ) -> Self {
        let pad = 4.0 * scale;
        let gap = 4.0 * scale;
        // The desktop showing between two pieces.
        let split = 8.0 * scale;
        let side = height - pad * 2.0;
        let item = |x: f32, w: f32| Bounds { x, y: pad, w, h: side };
        let piece = |from: f32, w: f32| Bounds { x: from, y: 0.0, w, h: height };

        // Wide enough for the network and sound symbols side by side.
        let wide = side * 1.6;
        let narrow = side * 0.7;
        let clock_width = 100.0 * scale;
        let system_width = pad * 2.0 + narrow + gap + wide + gap + clock_width;

        // Leaves the apps room for at least a handful. The figures get theirs
        // first, then the player.
        let least = pad * 2.0 + side * 8.0;
        let mut spare = width - system_width - split - least;
        let mut fits = |wanted: f32| {
            let needs = wanted + pad * 2.0 + split;
            let fits = wanted > 0.0 && needs <= spare;
            if fits {
                spare -= needs;
            }
            fits.then_some(wanted)
        };
        let figures = fits(widgets[1]);
        let player = fits(widgets[0]);
        let width_of = |section| match section {
            Section::Media => player.map(|wanted| wanted + pad * 2.0),
            Section::Stats => figures.map(|wanted| wanted + pad * 2.0),
            Section::System => Some(system_width),
            // Settled by the room the others leave.
            Section::Apps => Some(0.0),
        };

        let present: Vec<(Section, f32)> = order
            .into_iter()
            .filter_map(|section| width_of(section).map(|w| (section, w)))
            .collect();
        let middle = present.iter().position(|&(section, _)| section == Section::Apps);
        let (before, after) = present.split_at(middle.unwrap_or(0));
        let mut spots = Vec::new();
        // Where the apps' piece may start and end.
        let mut from = 0.0;
        for &(section, w) in before {
            spots.push((section, piece(from, w)));
            from += w + split;
        }
        let mut to = width;
        for &(section, w) in after.iter().skip(1).rev() {
            spots.push((section, piece(to - w, w)));
            to -= w + split;
        }

        let room = (to - from - pad * 2.0).max(0.0);
        let n = count as f32;
        // Each app takes one step: a gap and then its button. Both shrink.
        let step = ((room - side).max(0.0) / n.max(1.0)).min(side + gap);
        let spacing = gap.min(step / 4.0);
        let total = side + n * step;
        let left = match align {
            Align::Center => ((width - total) / 2.0).min(to - pad - total).max(from + pad),
            Align::Left => from + pad,
        };
        let apps = (0..count)
            .map(|i| item(left + side + spacing + i as f32 * step, step - spacing))
            .collect();
        spots.push((Section::Apps, piece(left - pad, total + pad * 2.0)));
        spots.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
        let (sections, panels): (Vec<Section>, Vec<Bounds>) = spots.into_iter().unzip();

        let found = |wanted: Section| {
            sections.iter().position(|&section| section == wanted).map(|at| panels[at])
        };
        let widget = |section, wanted: Option<f32>| {
            found(section).zip(wanted).map(|(spot, wanted)| item(spot.x + pad, wanted))
        };
        let media = widget(Section::Media, player);
        let stats = widget(Section::Stats, figures);
        // There is always a piece for the system items.
        let system = found(Section::System).unwrap_or_default();
        let tray = item(system.x + pad, narrow);
        let quick = item(tray.x + narrow + gap, wide);
        let clock = item(quick.x + wide + gap, clock_width);

        let start = item(left, side);
        Self { start, apps, media, stats, tray, quick, clock, panels, sections }
    }

    /// The piece of glass of `section`, if it is on the bar.
    pub fn section(&self, section: Section) -> Option<Bounds> {
        let at = self.sections.iter().position(|&known| known == section)?;
        self.panels.get(at).copied()
    }

    /// Puts `section` and what is on it `by` pixels to the right, for drawing
    /// it on its way somewhere.
    pub fn slide(&mut self, section: Section, by: f32) {
        let shift = |area: &mut Bounds| area.x += by;
        if let Some(at) = self.sections.iter().position(|&known| known == section) {
            self.panels.get_mut(at).into_iter().for_each(shift);
        }
        match section {
            Section::Media => self.media.iter_mut().for_each(shift),
            Section::Stats => self.stats.iter_mut().for_each(shift),
            Section::Apps => std::iter::once(&mut self.start).chain(&mut self.apps).for_each(shift),
            Section::System => {
                [&mut self.tray, &mut self.quick, &mut self.clock].into_iter().for_each(shift);
            }
        }
    }

    pub fn section_at(&self, x: f32, y: f32) -> Option<Section> {
        let at = self.panels.iter().position(|panel| panel.contains(x, y))?;
        self.sections.get(at).copied()
    }

    /// `order` with `held` moved to where the pointer is: after every other
    /// piece whose middle it has passed.
    pub fn reorder(&self, order: Order, held: Section, x: f32) -> Order {
        let mut next: Vec<Section> = order.into_iter().filter(|&s| s != held).collect();
        let middle = |section: Section| self.section(section).map(|piece| piece.x + piece.w / 2.0);
        let ahead = next.iter().position(|&s| middle(s).is_some_and(|middle| middle >= x));
        // With none ahead it goes to the end, and with none passed to the front.
        let at = ahead.map_or(next.len(), |ahead| {
            let passed = next[..ahead].iter().rposition(|&s| middle(s).is_some());
            passed.map_or(0, |passed| passed + 1)
        });
        next.insert(at, held);
        let next = Order::try_from(next).unwrap_or(order);
        // Moving past a piece that is not on show changes nothing to be seen.
        let shown = |order: Order| order.into_iter().filter(|s| self.sections.contains(s));
        if shown(next).eq(shown(order)) {
            order
        } else {
            next
        }
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Target> {
        if self.start.contains(x, y) {
            Some(Target::Start)
        } else if self.media.is_some_and(|b| b.contains(x, y)) {
            Some(Target::Media)
        } else if self.stats.is_some_and(|b| b.contains(x, y)) {
            Some(Target::Stats)
        } else if self.tray.contains(x, y) {
            Some(Target::Tray)
        } else if self.quick.contains(x, y) {
            Some(Target::QuickSettings)
        } else if self.clock.contains(x, y) {
            Some(Target::Clock)
        } else {
            self.apps.iter().position(|b| b.contains(x, y)).map(Target::App)
        }
    }
}

/// An arrow key in the Start menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    Left,
    Right,
}

/// The Start menu: a search box over one scrolling column, which holds grids of
/// tiles and then a list. Items are numbered from the top.
#[derive(Debug)]
pub struct StartLayout {
    pub search: Bounds,
    /// The part of the window the column scrolls in.
    pub view: Bounds,
    /// Headings and items are placed from the top of the unscrolled column;
    /// [`StartLayout::on_screen`] turns them into window positions. There is a
    /// heading for each grid that has tiles, then one for the list.
    pub headings: Vec<Bounds>,
    pub items: Vec<Bounds>,
    /// Tiles in each of those grids.
    grids: Vec<usize>,
    height: f32,
}

impl StartLayout {
    /// `grids` gives each grid's size, and `list` the number of rows if there is
    /// a list at all. Empty grids take no room.
    pub fn new(width: f32, height: f32, grids: &[usize], list: Option<usize>, scale: f32) -> Self {
        let pad = 16.0 * scale;
        let search = Bounds { x: pad, y: pad, w: width - pad * 2.0, h: 40.0 * scale };
        let top = search.y + search.h + 8.0 * scale;
        let view = Bounds { x: pad, y: top, w: search.w, h: (height - top - pad / 2.0).max(0.0) };

        let columns = 5;
        let (title, cell, row) = (32.0 * scale, 80.0 * scale, 36.0 * scale);
        let mut y = 0.0;
        let heading = |y: &mut f32| {
            let area = Bounds { x: 0.0, y: *y, w: view.w, h: title };
            *y += title;
            area
        };

        let grids: Vec<usize> = grids.iter().copied().filter(|&count| count > 0).collect();
        let mut headings = Vec::new();
        let mut items = Vec::new();
        let wide = view.w / columns as f32;
        for &count in &grids {
            headings.push(heading(&mut y));
            for index in 0..count {
                let (column, line) = ((index % columns) as f32, (index / columns) as f32);
                items.push(Bounds { x: column * wide, y: y + line * cell, w: wide, h: cell });
            }
            y += count.div_ceil(columns) as f32 * cell;
        }
        if let Some(listed) = list {
            headings.push(heading(&mut y));
            for _ in 0..listed {
                items.push(Bounds { x: 0.0, y, w: view.w, h: row });
                y += row;
            }
        }
        Self { search, view, headings, items, grids, height: y }
    }

    /// Whether item `index` is in a grid rather than the list.
    pub fn is_tile(&self, index: usize) -> bool {
        index < self.grids.iter().sum()
    }

    /// Which grid or list holds item `index`, and its first item.
    fn section(&self, index: usize) -> (usize, usize) {
        let mut first = 0;
        for (section, &count) in self.grids.iter().enumerate() {
            if index < first + count {
                return (section, first);
            }
            first += count;
        }
        (self.grids.len(), first)
    }

    /// The heading under a point in the window.
    pub fn heading_at(&self, x: f32, y: f32, scroll: f32) -> Option<usize> {
        if !self.view.contains(x, y) {
            return None;
        }
        let (x, y) = (x - self.view.x, y - self.view.y + scroll);
        self.headings.iter().position(|area| area.contains(x, y))
    }

    pub fn max_scroll(&self) -> f32 {
        (self.height - self.view.h).max(0.0)
    }

    pub fn on_screen(&self, area: Bounds, scroll: f32) -> Bounds {
        Bounds { x: self.view.x + area.x, y: self.view.y + area.y - scroll, ..area }
    }

    /// The item under a point in the window. Scrolled-out parts do not count.
    pub fn hit(&self, x: f32, y: f32, scroll: f32) -> Option<usize> {
        if !self.view.contains(x, y) {
            return None;
        }
        let (x, y) = (x - self.view.x, y - self.view.y + scroll);
        self.items.iter().position(|area| area.contains(x, y))
    }

    /// The nearest scroll position that shows item `index` in full. The first
    /// row of each section brings its heading along.
    pub fn reveal(&self, index: usize, scroll: f32) -> f32 {
        let Some(area) = self.items.get(index) else { return scroll };
        let (section, first) = self.section(index);
        let heading = (self.items[first].y == area.y).then(|| self.headings[section]);
        let top = heading.map_or(area.y, |heading| heading.y);
        let bottom = area.y + area.h;
        scroll.max(bottom - self.view.h).min(top).clamp(0.0, self.max_scroll())
    }

    /// Where an arrow key goes from item `index`.
    pub fn step(&self, index: usize, direction: Move) -> usize {
        let Some(last) = self.items.len().checked_sub(1) else { return 0 };
        let index = index.min(last);
        let from = self.items[index];
        let beside = |next: usize| {
            let along = self.is_tile(index) && next <= last;
            if along && self.section(next).0 == self.section(index).0 {
                next
            } else {
                index
            }
        };
        match direction {
            Move::Left => index.checked_sub(1).map_or(index, beside),
            Move::Right => beside(index + 1),
            // The nearest row that way, and in it the item closest across.
            Move::Up | Move::Down => {
                let way = if direction == Move::Down { 1.0 } else { -1.0 };
                let apart = |area: &Bounds| ((area.y - from.y) * way, (area.x - from.x).abs());
                self.items
                    .iter()
                    .enumerate()
                    .filter(|(_, area)| apart(area).0 > 0.0)
                    .min_by(|(_, a), (_, b)| {
                        let (a, b) = (apart(a), apart(b));
                        a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
                    })
                    .map_or(index, |(next, _)| next)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DockMetrics {
    /// Icon edge at rest, in physical pixels.
    pub icon: f32,
    pub gap: f32,
    pub pad: f32,
    /// Extra scale of the icon under the pointer: 0.5 means 150%.
    pub magnify: f32,
}

impl DockMetrics {
    /// Pointer distance over which neighbours still grow.
    fn reach(&self) -> f32 {
        (self.icon + self.gap) * 2.5
    }

    fn rest_width(&self, count: usize) -> f32 {
        let n = count as f32;
        self.pad * 2.0 + n * self.icon + (n - 1.0).max(0.0) * self.gap
    }

    /// Upper bound of the panel width, used to size the window once.
    pub fn max_width(&self, count: usize) -> f32 {
        self.rest_width(count) + count as f32 * self.icon * self.magnify
    }

    pub fn panel_height(&self) -> f32 {
        self.icon + self.pad * 2.0
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub left: f32,
    pub size: f32,
}

fn scale_for(distance: f32, reach: f32, magnify: f32) -> f32 {
    if distance >= reach {
        return 1.0;
    }
    1.0 + magnify * 0.5 * (1.0 + (std::f32::consts::PI * distance / reach).cos())
}

/// Places `count` icons in a panel centred on `center_x`.
///
/// `strength` is 0 at rest and 1 when fully hovered. Distances are measured
/// against the resting positions, so icons do not chase the pointer.
/// Returns the slots and the panel width.
pub fn arrange(
    metrics: &DockMetrics,
    count: usize,
    center_x: f32,
    pointer_x: f32,
    strength: f32,
) -> (Vec<Slot>, f32) {
    let rest_left = center_x - metrics.rest_width(count) / 2.0 + metrics.pad;
    let sizes: Vec<f32> = (0..count)
        .map(|i| {
            let rest_center = rest_left + i as f32 * (metrics.icon + metrics.gap) + metrics.icon / 2.0;
            let distance = (pointer_x - rest_center).abs();
            metrics.icon * scale_for(distance, metrics.reach(), metrics.magnify * strength)
        })
        .collect();

    let gaps = metrics.gap * count.saturating_sub(1) as f32;
    let width = metrics.pad * 2.0 + sizes.iter().sum::<f32>() + gaps;
    let mut left = center_x - width / 2.0 + metrics.pad;
    let slots = sizes
        .into_iter()
        .map(|size| {
            let slot = Slot { left, size };
            left += size + metrics.gap;
            slot
        })
        .collect();
    (slots, width)
}

/// The rows of a right-click menu, in its own window's pixels.
pub struct MenuLayout {
    pub width: f32,
    pub height: f32,
    pub rows: Vec<Bounds>,
}

impl MenuLayout {
    /// `separators` says which rows are dividing lines; `label` is the width
    /// of the longest words.
    pub fn new(separators: &[bool], label: f32, scale: f32) -> Self {
        let pad = 6.0 * scale;
        // Room for the tick before the words and the arrow after them.
        let width = (label + 76.0 * scale).max(208.0 * scale).ceil();
        let mut y = pad;
        let rows = separators
            .iter()
            .map(|&separator| {
                let h = if separator { 9.0 } else { 32.0 } * scale;
                let row = Bounds { x: pad, y, w: width - pad * 2.0, h };
                y += h;
                row
            })
            .collect();
        Self { width, height: (y + pad).ceil(), rows }
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| x >= row.x && x < row.x + row.w && y >= row.y && y < row.y + row.h)
    }
}

/// Where a menu of `size` asked for at `at` goes: below and to the right,
/// turned the other way where it would leave `area`.
pub fn place_menu(at: (f32, f32), size: (f32, f32), area: Bounds) -> (f32, f32) {
    let along = |at: f32, length: f32, start: f32, room: f32| {
        let wanted = if at + length <= start + room { at } else { at - length };
        wanted.min(start + room - length).max(start)
    };
    (along(at.0, size.0, area.x, area.w), along(at.1, size.1, area.y, area.h))
}

/// Where a submenu goes: level with its row, to the right of `parent`, or to
/// the left where there is no room. `row_top` is on the same scale as `area`.
pub fn place_submenu(parent: Bounds, row_top: f32, size: (f32, f32), area: Bounds) -> (f32, f32) {
    let right = parent.x + parent.w - 4.0;
    let x = if right + size.0 <= area.x + area.w { right } else { parent.x - size.0 + 4.0 };
    let y = row_top.min(area.y + area.h - size.1).max(area.y);
    (x.max(area.x), y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_rows_stack_and_hit() {
        let menu = MenuLayout::new(&[false, true, false], 300.0, 1.0);
        assert_eq!(menu.width, 376.0);
        assert_eq!(menu.height, 6.0 + 32.0 + 9.0 + 32.0 + 6.0);
        assert_eq!(menu.hit(20.0, 10.0), Some(0));
        assert_eq!(menu.hit(20.0, 50.0), Some(2));
        assert_eq!(menu.hit(2.0, 10.0), None);
        assert_eq!(MenuLayout::new(&[false], 0.0, 2.0).width, 416.0);
    }

    #[test]
    fn menus_stay_on_screen() {
        let area = Bounds { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 };
        assert_eq!(place_menu((100.0, 100.0), (200.0, 300.0), area), (100.0, 100.0));
        // Near the bottom right it opens up and to the left.
        assert_eq!(place_menu((950.0, 790.0), (200.0, 300.0), area), (750.0, 490.0));
        // Asked for below the work area, as over a taskbar, it sits on its edge.
        assert_eq!(place_menu((100.0, 900.0), (200.0, 300.0), area), (100.0, 500.0));

        let parent = Bounds { x: 700.0, y: 400.0, w: 200.0, h: 100.0 };
        assert_eq!(place_submenu(parent, 420.0, (200.0, 100.0), area), (504.0, 420.0));
        let parent = Bounds { x: 100.0, ..parent };
        assert_eq!(place_submenu(parent, 760.0, (200.0, 100.0), area), (296.0, 700.0));
    }

    const M: DockMetrics = DockMetrics { icon: 48.0, gap: 8.0, pad: 10.0, magnify: 0.5 };

    #[test]
    fn resting_dock_is_even() {
        let (slots, width) = arrange(&M, 3, 300.0, 0.0, 0.0);
        assert_eq!(width, 180.0);
        assert!(slots.iter().all(|s| s.size == 48.0));
        assert_eq!(slots[1].left + 24.0, 300.0);
    }

    #[test]
    fn hovered_icon_is_the_largest_and_fits_the_window() {
        let (slots, width) = arrange(&M, 5, 400.0, 400.0, 1.0);
        assert_eq!(slots[2].size, 72.0);
        assert!(slots[0].size < slots[1].size && slots[1].size < slots[2].size);
        assert!(width <= M.max_width(5));
    }

    /// A bar 48 high at 96 DPI, its pieces in their usual order.
    fn usual(width: f32, count: usize, align: Align, widgets: [f32; 2]) -> BarLayout {
        BarLayout::new(width, 48.0, count, 1.0, align, usual_order(align), widgets)
    }

    /// A centred bar with everything on it, 2000 wide.
    fn ordered(order: Order) -> BarLayout {
        BarLayout::new(2000.0, 48.0, 4, 1.0, Align::Center, order, [290.0, 236.0])
    }

    #[test]
    fn pieces_come_in_the_order_given() {
        use Section::{Apps, Media, Stats, System};
        for align in [Align::Center, Align::Left] {
            for order in [[System, Apps, Stats, Media], [Media, System, Stats, Apps]] {
                let bar = BarLayout::new(2000.0, 48.0, 4, 1.0, align, order, [290.0, 236.0]);
                assert_eq!(bar.sections, order);
                assert!(bar.panels.windows(2).all(|p| p[0].x + p[0].w <= p[1].x - 8.0));
                assert!(bar.panels[0].x >= 0.0 && bar.panels[3].x + bar.panels[3].w <= 2000.0);
                // What is on a piece goes with it.
                let system = bar.section(System).unwrap();
                assert!(system.contains(bar.tray.x, 24.0) && system.contains(bar.clock.x, 24.0));
                assert_eq!(bar.hit(bar.clock.x + 1.0, 24.0), Some(Target::Clock));
                let stats = bar.section(Stats).unwrap();
                assert!(stats.contains(bar.stats.unwrap().x, 24.0));
            }
        }
        // Centred apps stay in the middle whatever is on either side.
        let spot = |bar: BarLayout| bar.section(Apps).unwrap().x;
        assert_eq!(spot(ordered([Media, Stats, Apps, System])), spot(ordered([System, Apps, Stats, Media])));
    }

    #[test]
    fn a_dragged_piece_goes_past_the_middles_it_crosses() {
        use Section::{Apps, Media, Stats, System};
        let order = [Media, Stats, Apps, System];
        let bar = ordered(order);
        let middle = |section| {
            let piece = bar.section(section).unwrap();
            piece.x + piece.w / 2.0
        };
        // Where it was picked up, nothing moves.
        assert_eq!(bar.reorder(order, System, middle(System)), order);
        let next = bar.reorder(order, System, middle(Apps) - 1.0);
        assert_eq!(next, [Media, Stats, System, Apps]);
        // Held still there, it stays where it has got to.
        assert_eq!(ordered(next).reorder(next, System, middle(Apps) - 1.0), next);
        assert_eq!(bar.reorder(order, Media, 1999.0), [Stats, Apps, System, Media]);
        assert_eq!(bar.reorder(order, System, 0.0), [System, Media, Stats, Apps]);
    }

    #[test]
    fn a_piece_that_is_not_on_show_does_not_count() {
        use Section::{Apps, Media, Stats, System};
        let order = [Media, Stats, Apps, System];
        let bare = usual(2000.0, 4, Align::Center, [0.0; 2]);
        assert_eq!(bare.sections, [Apps, System]);
        assert_eq!(bare.reorder(order, Apps, 0.0), order);
        assert_eq!(bare.reorder(order, System, 0.0), [System, Media, Stats, Apps]);
    }

    #[test]
    fn an_order_is_read_back_only_when_whole() {
        let order = [Section::System, Section::Apps, Section::Media, Section::Stats];
        assert_eq!(order_text(order), "system, apps, media, stats");
        assert_eq!(parse_order(&order_text(order)), Some(order));
        for wrong in ["auto", "apps, system", "apps, apps, media, stats", "a, b, c, d"] {
            assert_eq!(parse_order(wrong), None);
        }
    }

    #[test]
    fn bar_centres_apps_and_hits_them() {
        let bar = usual(1000.0, 3, Align::Center, [0.0; 2]);
        let last = bar.apps[2];
        assert_eq!(bar.start.x, 1000.0 - (last.x + last.w));
        assert_eq!(bar.hit(last.x + 1.0, 20.0), Some(Target::App(2)));
        assert_eq!(bar.hit(bar.clock.x + 1.0, 20.0), Some(Target::Clock));
        assert_eq!(bar.hit(1.0, 20.0), None);
    }

    #[test]
    fn crowded_bar_never_overlaps_the_system_items() {
        for count in [0, 1, 12, 40, 200] {
            for align in [Align::Center, Align::Left] {
                let bar = usual(800.0, count, align, [0.0; 2]);
                let end = bar.apps.last().map_or(bar.start.x + bar.start.w, |b| b.x + b.w);
                assert!(bar.start.x >= 0.0 && end <= bar.quick.x, "{count} apps overflow");
            }
        }
    }

    #[test]
    fn widgets_take_the_left_of_a_centred_bar_and_make_way_on_a_narrow_one() {
        let bar = usual(2000.0, 30, Align::Center, [290.0, 236.0]);
        let (media, stats) = (bar.media.unwrap(), bar.stats.unwrap());
        assert!(media.x + media.w < stats.x && stats.x + stats.w < bar.start.x);
        assert_eq!(bar.hit(media.x + 1.0, 20.0), Some(Target::Media));
        assert_eq!(bar.hit(stats.x + 1.0, 20.0), Some(Target::Stats));

        // On the left, the apps come first and the widgets end the bar.
        let left = usual(2000.0, 30, Align::Left, [290.0, 236.0]);
        let (media, stats) = (left.media.unwrap(), left.stats.unwrap());
        assert!(left.apps[29].x + left.apps[29].w < media.x);
        assert!(media.x + media.w < stats.x && stats.x + stats.w < left.tray.x);

        let narrow = usual(800.0, 3, Align::Center, [290.0, 236.0]);
        assert!(narrow.stats.is_some() && narrow.media.is_none());
    }

    #[test]
    fn each_kind_of_thing_has_its_own_glass() {
        for align in [Align::Center, Align::Left] {
            for (width, count) in [(2000.0, 30), (1400.0, 4), (800.0, 40)] {
                let bar = usual(width, count, align, [290.0, 236.0]);
                let widgets = [bar.media, bar.stats].iter().flatten().count();
                assert_eq!(bar.panels.len(), widgets + 2);
                let mut panels = bar.panels.clone();
                panels.sort_by(|a, b| a.x.total_cmp(&b.x));
                // Desktop shows between them, and none leaves the bar.
                assert!(panels.windows(2).all(|p| p[0].x + p[0].w <= p[1].x - 8.0));
                assert!(panels.iter().all(|p| p.x >= 0.0 && p.x + p.w <= width));
                // A gap is nobody's.
                let between = panels[0].x + panels[0].w + 1.0;
                assert_eq!(bar.hit(between, 24.0), None);
            }
        }
    }

    #[test]
    fn a_left_bar_starts_at_the_edge() {
        let centred = usual(1000.0, 3, Align::Center, [0.0; 2]);
        let left = usual(1000.0, 3, Align::Left, [0.0; 2]);
        assert_eq!(left.start.x, 4.0);
        assert_eq!(left.apps[1].x - left.start.x, centred.apps[1].x - centred.start.x);
        assert_eq!((left.quick, left.clock), (centred.quick, centred.clock));
    }

    #[test]
    fn start_menu_hits_what_is_visible() {
        let menu = StartLayout::new(600.0, 600.0, &[7], Some(30), 1.0);
        let first = menu.on_screen(menu.items[0], 0.0);
        assert_eq!(menu.hit(first.x + 1.0, first.y + 1.0, 0.0), Some(0));
        // The search box covers whatever has scrolled under it.
        assert_eq!(menu.hit(menu.search.x + 1.0, menu.search.y + 1.0, 100.0), None);
        let end = menu.max_scroll();
        let last = menu.on_screen(menu.items[36], end);
        assert_eq!(last.y + last.h, menu.view.y + menu.view.h);
        assert_eq!(menu.hit(last.x + 1.0, last.y + 1.0, end), Some(36));
    }

    #[test]
    fn start_menu_arrows_cross_between_grid_and_list() {
        // Seven pins make rows of five and two.
        let menu = StartLayout::new(600.0, 600.0, &[7], Some(3), 1.0);
        assert_eq!(menu.step(1, Move::Down), 6);
        assert_eq!(menu.step(4, Move::Down), 6);
        assert_eq!(menu.step(6, Move::Down), 7);
        assert_eq!(menu.step(7, Move::Up), 5);
        assert_eq!(menu.step(9, Move::Down), 9);
        assert_eq!(menu.step(0, Move::Up), 0);
        assert_eq!(menu.step(6, Move::Right), 6);
        let list_only = StartLayout::new(600.0, 600.0, &[0, 0], Some(3), 1.0);
        assert_eq!(list_only.step(0, Move::Up), 0);
        assert_eq!(list_only.step(0, Move::Right), 0);
        assert_eq!(list_only.headings.len(), 1);
    }

    #[test]
    fn start_menu_stacks_grids() {
        // Seven pins, then two groups, then the list.
        let menu = StartLayout::new(600.0, 600.0, &[7, 2], Some(3), 1.0);
        assert_eq!(menu.headings.len(), 3);
        assert!(menu.is_tile(8) && !menu.is_tile(9));
        // Down from the last row of pins lands on a group, then on the list.
        assert_eq!(menu.step(6, Move::Down), 8);
        assert_eq!(menu.step(8, Move::Down), 9);
        assert_eq!(menu.step(9, Move::Up), 7);
        // Left and right stay inside a grid.
        assert_eq!(menu.step(6, Move::Right), 6);
        assert_eq!(menu.step(7, Move::Left), 7);
        assert_eq!(menu.step(7, Move::Right), 8);
        let second = menu.on_screen(menu.headings[1], 0.0);
        assert_eq!(menu.heading_at(second.x + 1.0, second.y + 1.0, 0.0), Some(1));
        // A group's first row brings its own heading into view.
        assert_eq!(menu.reveal(7, menu.max_scroll()), menu.headings[1].y.min(menu.max_scroll()));
    }

    #[test]
    fn start_menu_scrolls_just_far_enough() {
        let menu = StartLayout::new(600.0, 400.0, &[5], Some(40), 1.0);
        let scrolled = menu.reveal(30, 0.0);
        let item = menu.on_screen(menu.items[30], scrolled);
        assert_eq!(item.y + item.h, menu.view.y + menu.view.h);
        assert_eq!(menu.reveal(30, scrolled), scrolled);
        // Going back to the top brings the heading back too.
        assert_eq!(menu.reveal(0, scrolled), 0.0);
    }

    #[test]
    fn an_empty_start_menu_does_not_panic() {
        let menu = StartLayout::new(600.0, 400.0, &[], Some(0), 1.0);
        assert_eq!(menu.max_scroll(), 0.0);
        assert_eq!(menu.step(0, Move::Down), 0);
        assert_eq!(menu.reveal(0, 0.0), 0.0);
    }

    #[test]
    fn empty_dock_does_not_panic() {
        let (slots, width) = arrange(&M, 0, 100.0, 100.0, 1.0);
        assert!(slots.is_empty());
        assert_eq!(width, 20.0);
    }
}
