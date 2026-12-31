//! The island: a clock pill at the top that grows into a status card on hover,
//! and from one of the card's tabs into that tab. While something is playing,
//! the pill shows its cover and the card has a player.

use std::path::PathBuf;
use std::time::Instant;

use windows::core::{w, Result};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetTimer};

use crate::config::{Config, Setting};
use crate::draw::{fade, font, symbols, text};
use crate::feed::Snapshot;
use crate::frames::Frames;
use crate::glass::{draw_glass, Bounds, Glass, Renderer};
use crate::spring::Spring;
use crate::theme::Theme;
use crate::tools::{self, Tools, View};
use crate::widgets::{self, Change, Cover, Painter, Shown};
use crate::{clock, win};

const ANIMATION_TIMER: usize = 1;
pub const CLOCK_TIMER: usize = 2;

const COLLAPSED: (f32, f32) = (168.0, 34.0);
const EXPANDED: (f32, f32) = (340.0, 112.0);
/// The card's height when there is nothing to say under the date.
const PLAIN: f32 = 90.0;
/// Added to the card while something is playing.
const PLAYER_ROW: f32 = 48.0;
/// The cover on the pill, and its distance from the pill's end.
const PILL_ART: (f32, f32) = (22.0, 7.0);
/// The glass is more solid behind an open tab, which is read and typed in.
const OPEN_ALPHA: u8 = 184;

pub struct Island {
    pub glass: Glass,
    tools: Tools,
    scale: f32,
    clock_24h: bool,
    /// From the pill to the card.
    card: Spring,
    /// From the card to an open tab.
    tab: Spring,
    last_tick: Option<Instant>,
    /// Ticks the animation while something is moving.
    frames: Option<Frames>,
    /// What is on screen, so the clock timer only repaints on a change.
    shown: Lines,
    player: Shown,
    /// The part of the player under the pointer.
    player_hover: Option<widgets::Button>,
    /// The cover at the pill's size; the card's is kept by `player`.
    pill_cover: Cover,
}

#[derive(Default, PartialEq)]
struct Lines {
    time: String,
    date: String,
    status: String,
    /// Left on the focus timer, while it is under way.
    countdown: Option<String>,
}

impl Island {
    pub fn new(renderer: &Renderer, folder: PathBuf) -> Result<Self> {
        let glass = Glass::new(renderer, w!("Vitrine Island"))?;
        let tools = Tools::new(glass.hwnd, folder);
        Ok(Self {
            glass,
            tools,
            scale: 1.0,
            clock_24h: false,
            card: Spring::new(0.0, 300.0, 28.0),
            tab: Spring::new(0.0, 300.0, 28.0),
            last_tick: None,
            frames: None,
            shown: Lines::default(),
            player: Shown::default(),
            player_hover: None,
            pill_cover: Cover::default(),
        })
    }

    pub fn configure(&mut self, config: &Config, theme: &Theme) -> Result<()> {
        self.clock_24h = config.clock_24h;
        self.scale = unsafe { GetDpiForWindow(self.glass.hwnd) } as f32 / 96.0;
        self.tools.configure(config);
        self.player.want_media = config.media;
        let s = self.scale;
        let work = win::work_area()?;
        // Always room for an open tab; only the panel's shape catches the mouse.
        // A little slack for the spring's overshoot.
        let width = ((EXPANDED.0.max(tools::OPEN.0) + 16.0) * s) as i32;
        let height = ((tools::OPEN.1 + 12.0) * s) as i32;
        let x = work.left + (work.right - work.left - width) / 2;
        let y = work.top + (8.0 * s) as i32;
        self.glass.place(x, y, width, height)?;
        self.follow(theme)?;
        unsafe { SetTimer(Some(self.glass.hwnd), CLOCK_TIMER, 1000, None) };
        Ok(())
    }

    /// Whether a tab is open.
    pub fn open(&self) -> bool {
        self.tools.view() == View::Open
    }

    /// The card's time and date, with a line more for a timer or a battery.
    fn clock_height(&self) -> f32 {
        if self.tools.countdown().is_some() || battery().is_some() {
            EXPANDED.1
        } else {
            PLAIN
        }
    }

    fn card_height(&self) -> f32 {
        let player = if self.player.playing().is_some() { PLAYER_ROW } else { 0.0 };
        let tabs = if self.tools.enabled() { tools::TAB_ROW } else { 0.0 };
        self.clock_height() + player + tabs
    }

    /// Where the player sits on the card once it has stopped growing.
    fn player_area(&self) -> Bounds {
        let s = self.scale;
        let card = self.centred(EXPANDED.0, self.card_height());
        Bounds {
            x: card.x + 12.0 * s,
            y: (self.clock_height() - 4.0) * s,
            w: card.w - 24.0 * s,
            h: widgets::HEIGHT * s,
        }
    }

    /// The part of the player under a point, while the card shows it.
    pub fn player_at(&self, x: f32, y: f32) -> Option<widgets::Button> {
        if self.tools.view() != View::Card || self.player.playing().is_none() {
            return None;
        }
        widgets::media_hit(self.player_area(), self.scale, x, y)
    }

    /// News of what is playing.
    pub fn take(&mut self, latest: Snapshot, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if self.player.take(latest) != Change::Nothing {
            self.changed(renderer, theme)?;
        }
        Ok(())
    }

    /// A panel of this size, centred at the top of the window, in pixels.
    fn centred(&self, w: f32, h: f32) -> Bounds {
        let s = self.scale;
        let window = EXPANDED.0.max(tools::OPEN.0) + 16.0;
        Bounds { x: (window - w) / 2.0 * s, y: 0.0, w: w * s, h: h * s }
    }

    /// Brings the shape, the glass and the window in line with what the tabs
    /// are showing.
    fn follow(&mut self, theme: &Theme) -> Result<()> {
        let view = self.tools.view();
        let open = view == View::Open;
        // Only an open tab may take the keyboard from what is being typed in.
        win::set_activatable(self.glass.hwnd, open);
        self.glass.set_tint(if open { theme.solid_tint(OPEN_ALPHA) } else { theme.tint })?;

        let (w, h) = if open { tools::OPEN } else { (EXPANDED.0, self.card_height()) };
        let frame = self.centred(w, h);
        self.tools.place(frame, self.scale);

        let (card, tab) = match view {
            View::Clock => (0.0, 0.0),
            View::Card => (1.0, 0.0),
            View::Open => (1.0, 1.0),
        };
        if (self.card.target, self.tab.target) != (card, tab) {
            (self.card.target, self.tab.target) = (card, tab);
            self.animate();
        }
        Ok(())
    }

    fn panel(&self) -> (Bounds, f32) {
        let (card, tab) = (self.card.value, self.tab.value);
        let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let w = mix(mix(COLLAPSED.0, EXPANDED.0, card), tools::OPEN.0, tab);
        let h = mix(mix(COLLAPSED.1, self.card_height(), card), tools::OPEN.1, tab);
        let radius = mix(mix(COLLAPSED.1 / 2.0, 28.0, card), 22.0, tab).min(h / 2.0);
        (self.centred(w, h), radius * self.scale)
    }

    fn lines(&self) -> Lines {
        let now = unsafe { GetLocalTime() };
        let countdown = self.tools.countdown();
        let mut status = Vec::new();
        if let Some(left) = &countdown {
            status.push(format!("Timer {left}"));
        }
        if let Some(percent) = battery() {
            status.push(format!("Battery {percent}%"));
        }

        Lines {
            time: clock::time(now.wHour, now.wMinute, self.clock_24h),
            date: clock::date(now.wDayOfWeek, now.wMonth, now.wDay),
            status: status.join("   "),
            countdown,
        }
    }

    /// Whether anything visible has changed. The pill shows only the time, and
    /// an open tab the time in its header.
    fn stale(&self) -> bool {
        let lines = self.lines();
        match self.tools.view() {
            View::Card => lines != self.shown,
            _ => (&lines.time, &lines.countdown) != (&self.shown.time, &self.shown.countdown),
        }
    }

    pub fn render(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        let (panel, radius) = self.panel();
        self.glass.set_panel(panel, radius)?;
        self.glass.set_input_region(panel, radius);
        self.shown = self.lines();
        self.tools.time = self.shown.time.clone();

        let s = self.scale;
        let t = self.card.value.clamp(0.0, 1.0);
        let view = self.tools.view();
        let player_area = self.player_area();
        let player_hover = self.player_hover;
        let Self { glass, tools, shown: lines, player, pill_cover, .. } = self;
        let Shown { latest, cover, want_media, .. } = player;
        let playing = latest.playing.as_ref().filter(|_| *want_media);
        let dwrite = &renderer.dwrite;
        tools.draw(theme, renderer, |tabs| {
            glass.draw(|target| {
                draw_glass(target, panel, radius, theme, s.max(1.0))?;
                // An open tab is uncovered as the panel grows.
                if view == View::Open {
                    return tabs(target);
                }
                let painter = Painter { target, renderer, theme, u: s };
                // Cross-fade: the small clock leaves as the card arrives.
                if t < 0.5 {
                    let style = font(dwrite, 14.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
                    let shade = 1.0 - t * 2.0;
                    if let Some(playing) = playing {
                        // The cover at one end, the timer or a note at the other.
                        let (edge, inset) = (PILL_ART.0 * s, PILL_ART.1 * s);
                        let y = panel.y + (panel.h - edge) / 2.0;
                        let art = Bounds { x: panel.x + inset, y, w: edge, h: edge };
                        painter.art(art, playing, pill_cover, shade)?;
                        text(target, &lines.time, &style, panel, fade(theme.text, shade))?;
                        let end = panel.x + panel.w - inset;
                        return match &lines.countdown {
                            Some(left) => {
                                let spot = Bounds { x: end - 46.0 * s, w: 44.0 * s, ..panel };
                                text(target, left, &style, spot, fade(theme.accent, shade))
                            }
                            None => {
                                let spot = Bounds { x: end - edge, y, w: edge, h: edge };
                                let note = symbols(dwrite, 13.0 * s)?;
                                let color =
                                    if playing.playing { theme.accent } else { theme.subtle };
                                let glyph = widgets::glyph::MUSIC;
                                text(target, glyph, &note, spot, fade(color, shade))
                            }
                        };
                    }
                    let Some(left) = &lines.countdown else {
                        return text(target, &lines.time, &style, panel, fade(theme.text, shade));
                    };
                    let half = Bounds { w: panel.w / 2.0, ..panel };
                    text(target, &lines.time, &style, half, fade(theme.text, shade))?;
                    let other = Bounds { x: half.x + half.w, ..half };
                    return text(target, left, &style, other, fade(theme.accent, shade));
                }
                let alpha = (t - 0.5) * 2.0;
                let row = |top: f32, height: f32| Bounds {
                    x: panel.x,
                    y: panel.y + top * s,
                    w: panel.w,
                    h: height * s,
                };
                let large = font(dwrite, 36.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
                let small = font(dwrite, 13.0 * s, DWRITE_FONT_WEIGHT_NORMAL)?;
                text(target, &lines.time, &large, row(10.0, 48.0), fade(theme.text, alpha))?;
                text(target, &lines.date, &small, row(60.0, 20.0), fade(theme.text, alpha))?;
                text(target, &lines.status, &small, row(82.0, 20.0), fade(theme.subtle, alpha))?;
                if let Some(playing) = playing {
                    painter.media(player_area, playing, player_hover, cover)?;
                }
                tabs(target)
            })
        })
    }

    fn animate(&mut self) {
        if self.last_tick.is_none() {
            self.last_tick = Some(Instant::now());
            self.frames = Some(Frames::start(self.glass.hwnd, ANIMATION_TIMER));
        }
    }

    /// Shows what a change to the tabs left behind.
    fn changed(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        self.follow(theme)?;
        self.render(renderer, theme)
    }

    pub fn pointer_moved(
        &mut self,
        x: f32,
        y: f32,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<()> {
        // Asked for on every move: the shape shrinking under a still pointer
        // does not count as leaving.
        win::track_leave(self.glass.hwnd);
        if self.tools.view() == View::Clock {
            self.tools.point(true);
        } else {
            let hover = self.player_at(x, y);
            let player = std::mem::replace(&mut self.player_hover, hover) != hover;
            if !self.tools.pointer_moved(x, y) && !player {
                return Ok(());
            }
        }
        self.changed(renderer, theme)
    }

    pub fn pointer_left(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        self.player_hover = None;
        self.tools.point(false);
        self.changed(renderer, theme)
    }

    pub fn press(&mut self, x: f32, y: f32, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if self.tools.press(x, y) {
            self.changed(renderer, theme)?;
        }
        Ok(())
    }

    /// A click. Returns a setting to be saved.
    pub fn release(
        &mut self,
        x: f32,
        y: f32,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<Option<Setting>> {
        let save = self.tools.release(x, y);
        self.changed(renderer, theme)?;
        if self.open() && unsafe { GetForegroundWindow() } != self.glass.hwnd {
            self.tools.take_keyboard();
        }
        Ok(save)
    }

    pub fn key(&mut self, key: VIRTUAL_KEY, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if self.tools.key(key) {
            self.changed(renderer, theme)?;
        }
        Ok(())
    }

    /// A UTF-16 unit typed. Returns a setting to be saved.
    pub fn character(
        &mut self,
        unit: u16,
        renderer: &Renderer,
        theme: &Theme,
    ) -> Result<Option<Setting>> {
        let save = self.tools.character(unit);
        self.changed(renderer, theme)?;
        Ok(save)
    }

    pub fn wheel(&mut self, notches: f32, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if self.tools.wheel(notches) {
            self.changed(renderer, theme)?;
        }
        Ok(())
    }

    pub fn capture_lost(&mut self) {
        self.tools.capture_lost();
    }

    /// The island has lost the keyboard to something else.
    pub fn dismiss(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if self.tools.dismiss() {
            self.changed(renderer, theme)?;
        }
        Ok(())
    }

    pub fn weather_arrived(&mut self, renderer: &Renderer, theme: &Theme) -> Result<()> {
        if self.tools.weather_arrived() {
            self.changed(renderer, theme)?;
        }
        Ok(())
    }

    /// Writes the notes if they have changed.
    pub fn flush(&mut self) {
        self.tools.flush();
    }

    pub fn timer(&mut self, id: usize, renderer: &Renderer, theme: &Theme) -> Result<()> {
        match (id, self.last_tick) {
            (ANIMATION_TIMER, Some(last)) => {
                if let Some(frames) = &self.frames {
                    frames.taken();
                }
                let now = Instant::now();
                let dt = (now - last).as_secs_f32();
                // Both are stepped, whether or not the first is still moving.
                let moving = [self.card.step(dt), self.tab.step(dt)].contains(&true);
                if moving {
                    self.last_tick = Some(now);
                } else {
                    self.last_tick = None;
                    self.frames = None;
                }
                self.render(renderer, theme)
            }
            (CLOCK_TIMER, _) if self.stale() => self.render(renderer, theme),
            // The card changes height as a timer starts and runs out.
            _ if self.tools.timer(id) => self.changed(renderer, theme),
            _ => Ok(()),
        }
    }
}

/// The charge left, on a machine that has a battery.
fn battery() -> Option<u8> {
    let mut power = SYSTEM_POWER_STATUS::default();
    // 255 means unknown, and flag 128 means there is no battery.
    let known = unsafe { GetSystemPowerStatus(&mut power) }.is_ok()
        && power.BatteryLifePercent <= 100
        && power.BatteryFlag & 128 == 0;
    known.then_some(power.BatteryLifePercent)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::media::NowPlaying;
    use crate::testing;

    /// An island at 96 DPI with room to paint, and the folder it keeps to.
    fn island() -> (testing::Folder, Island, Theme) {
        let folder = testing::Folder::new();
        let renderer = testing::renderer();
        let mut island = Island::new(renderer, folder.path().to_path_buf()).unwrap();
        island.scale = 1.0;
        island.glass.place(0, 0, 356, 490).unwrap();
        let config = Config::default();
        island.tools.configure(&config);
        island.player.want_media = config.media;
        (folder, island, crate::theme::current(&config))
    }

    fn song() -> Snapshot {
        let playing = NowPlaying {
            app: "player".into(),
            title: "song".into(),
            artist: "someone".into(),
            playing: true,
            can_previous: true,
            can_next: true,
            art: Some(std::sync::Arc::new(testing::bmp(8, 8))),
        };
        Snapshot { playing: Some(playing), ..Default::default() }
    }

    fn settle(island: &mut Island, theme: &Theme) {
        for _ in 0..500 {
            if island.last_tick.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
            island.timer(ANIMATION_TIMER, testing::renderer(), theme).unwrap();
        }
        panic!("the island never came to rest");
    }

    #[test]
    fn the_pill_grows_into_the_card_and_the_card_into_a_tab() {
        let (_folder, mut island, _) = island();
        let size = |island: &Island| {
            let (panel, _) = island.panel();
            (panel.x, panel.w, panel.h)
        };
        assert_eq!(size(&island), (94.0, COLLAPSED.0, COLLAPSED.1));
        island.card.value = 1.0;
        assert_eq!(size(&island), (8.0, EXPANDED.0, island.card_height()));
        island.tab.value = 1.0;
        assert_eq!(size(&island), (8.0, tools::OPEN.0, tools::OPEN.1));
    }

    #[test]
    fn the_card_makes_room_for_what_it_holds() {
        let (_folder, mut island, _) = island();
        let tabs = island.card_height();
        island.player.latest = song();
        assert_eq!(island.card_height(), tabs + PLAYER_ROW);
        island.player.want_media = false;
        island.tools.configure(&Config { island_tabs: false, ..Config::default() });
        assert_eq!(island.card_height(), tabs - tools::TAB_ROW);
    }

    #[test]
    fn pointing_at_the_pill_opens_the_card_and_leaving_shuts_it() {
        let (_folder, mut island, theme) = island();
        let renderer = testing::renderer();
        island.pointer_moved(178.0, 10.0, renderer, &theme).unwrap();
        assert_eq!(island.card.target, 1.0);
        settle(&mut island, &theme);
        assert_eq!(island.card.value, 1.0);
        island.pointer_left(renderer, &theme).unwrap();
        assert_eq!(island.card.target, 0.0);
        settle(&mut island, &theme);
        assert!(!island.open());
    }

    #[test]
    fn the_player_is_there_only_on_the_card() {
        let (_folder, mut island, theme) = island();
        let renderer = testing::renderer();
        island.take(song(), renderer, &theme).unwrap();
        let area = island.player_area();
        let (x, y) = (area.x + 4.0, area.y + 4.0);
        assert_eq!(island.player_at(x, y), None);
        island.pointer_moved(178.0, 10.0, renderer, &theme).unwrap();
        assert_eq!(island.player_at(x, y), Some(widgets::Button::Open));
        settle(&mut island, &theme);
    }

    #[test]
    fn a_tab_opened_from_the_card_is_painted_and_typed_in() {
        let (folder, mut island, theme) = island();
        let renderer = testing::renderer();
        island.tools.point(true);
        island.follow(&theme).unwrap();
        settle(&mut island, &theme);

        // The second tab of the four along the bottom of the card: to-dos.
        let (card, _) = island.panel();
        let wide = (card.w - 24.0) / 4.0;
        let (x, y) = (card.x + 12.0 + wide * 1.5, card.h - tools::TAB_ROW / 2.0);
        // Not `release`, which would take the keyboard from whoever has it.
        island.tools.release(x, y);
        island.follow(&theme).unwrap();
        settle(&mut island, &theme);
        assert!(island.open());

        for unit in "milk\r".encode_utf16() {
            assert_eq!(island.character(unit, renderer, &theme).unwrap(), None);
        }
        let kept = std::fs::read_to_string(folder.path().join("todos.txt")).unwrap();
        assert_eq!(kept, "[ ] milk\n");
        island.key(windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE, renderer, &theme)
            .unwrap();
        assert!(!island.open());
        island.flush();
    }

    #[test]
    #[ignore = "saves pictures to target/look"]
    fn look() {
        let (_folder, mut island, theme) = island();
        let renderer = testing::renderer();
        island.player.latest = song();
        // Without art: a decoded cover belongs to the surface it was made for.
        island.player.latest.playing.as_mut().unwrap().art = None;
        island.tools.point(true);
        island.follow(&theme).unwrap();
        settle(&mut island, &theme);
        let size = (EXPANDED.0.max(tools::OPEN.0) + 16.0, island.card_height());
        let clear = windows::UI::Color::default();
        testing::look("island-card", size, clear, 28.0, || {
            let (panel, radius) = island.panel();
            island.glass.draw(|target| {
                crate::draw::fill(target, panel, radius, fade(theme.subtle, 0.0))
            })
            .unwrap();
            paint_tint(&island, &theme);
            island.render(renderer, &theme).unwrap();
        });
        let (card, _) = island.panel();
        let wide = (card.w - 24.0) / 4.0;
        for (name, at) in [("island-tasks", 1.5), ("island-focus", 3.5)] {
            island.tools.release(card.x + 12.0 + wide * at, card.h - tools::TAB_ROW / 2.0);
            island.follow(&theme).unwrap();
            settle(&mut island, &theme);
            for unit in "Water the plants\rSend the invoice\r".encode_utf16() {
                island.character(unit, renderer, &theme).unwrap();
            }
            let size = (size.0, tools::OPEN.1);
            testing::look(name, size, clear, 22.0, || {
                paint_tint(&island, &theme);
                island.render(renderer, &theme).unwrap();
            });
            island.tools.release(card.w - 20.0, 26.0);
            island.tools.point(true);
            island.follow(&theme).unwrap();
            settle(&mut island, &theme);
        }
    }

    fn paint_tint(island: &Island, theme: &Theme) {
        let (panel, radius) = island.panel();
        let shade = windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
            r: f32::from(theme.tint.R) / 255.0,
            g: f32::from(theme.tint.G) / 255.0,
            b: f32::from(theme.tint.B) / 255.0,
            a: f32::from(theme.solid_tint(OPEN_ALPHA).A) / 255.0,
        };
        island.glass.draw(|target| crate::draw::fill(target, panel, radius, shade)).unwrap();
    }

    #[test]
    fn the_time_is_written_as_the_settings_say() {
        let (_folder, mut island, _) = island();
        island.clock_24h = true;
        assert_eq!(island.lines().time.len(), 5);
        island.clock_24h = false;
        assert!(island.lines().time.ends_with('M'));
        assert_eq!(island.lines().countdown, None);
    }
}
