//! The settings file: plain `key = value` lines, so no parser crate is needed.
//! No Windows calls.

use crate::color::Rgb;
use crate::layout::{self, Align, Order};

pub const DEFAULT_TEXT: &str = "\
# Vitrine settings. Change them in the settings window (right-click the taskbar
# or dock), or edit this file and press Reload there.

# auto, dark or light
theme = auto
# the colour of the glass and of highlights: auto, or #rrggbb
glass_color = auto
accent = auto
# 0.0 (clear glass) to 1.0 (solid)
tint = 0.45
# dock icon size, 24 to 96
icon_size = 48
# how much the hovered icon grows, 0.0 to 1.0
magnification = 0.45
# true for 14:30, false for 2:30 PM
clock_24h = false
# true replaces the Windows taskbar (and the dock) with Vitrine's.
# Tray icons are not available while it is on.
taskbar = false
# taskbar height, 36 to 72
taskbar_size = 48
# center, or left like classic Windows
taskbar_align = center
# the taskbar's pieces from left to right, or auto. Dragging one writes it.
taskbar_order = auto
# processor, graphics, memory and network figures on the taskbar or dock
stats = true
# what is playing, with buttons, on the taskbar or dock
media = true
# weather, to-dos, notes and a focus timer as tabs in the island
island_tabs = true
# The city the weather is for is typed in the island, and written here as
# 'weather_city = name'. Nothing is sent anywhere until then.
# auto, celsius or fahrenheit
weather_units = auto
# minutes of work and of rest on the focus timer
focus_minutes = 25
break_minutes = 5
# Start menu groups are lines of the form 'group = Name | app'. The Start menu
# writes them: right-click an app there. 'pin = group:Name' puts one on the
# taskbar, as right-clicking the group does.

# One line per pinned item: a program, shortcut, folder or file.
pin = %WINDIR%\\explorer.exe
pin = %ProgramFiles(x86)%\\Microsoft\\Edge\\Application\\msedge.exe
pin = %WINDIR%\\System32\\notepad.exe
pin = %WINDIR%\\System32\\cmd.exe
pin = %USERPROFILE%\\Downloads
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeChoice {
    Auto,
    Dark,
    Light,
}

impl ThemeChoice {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

/// What temperatures are given in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Units {
    /// As the Windows region measures.
    Auto,
    Celsius,
    Fahrenheit,
}

impl Units {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Celsius => "celsius",
            Self::Fahrenheit => "fahrenheit",
        }
    }
}

/// One value the settings window or island can change.
#[derive(Clone, Debug, PartialEq)]
pub enum Setting {
    Theme(ThemeChoice),
    /// `None` follows the theme.
    GlassColor(Option<Rgb>),
    /// `None` follows the Windows accent.
    Accent(Option<Rgb>),
    Tint(f32),
    IconSize(f32),
    Magnification(f32),
    Clock24h(bool),
    Taskbar(bool),
    TaskbarSize(f32),
    TaskbarAlign(Align),
    /// `None` is the usual order for the alignment.
    TaskbarOrder(Option<Order>),
    Stats(bool),
    Media(bool),
    IslandTabs(bool),
    WeatherCity(String),
    WeatherUnits(Units),
    FocusMinutes(u32),
    BreakMinutes(u32),
    WallpaperFolder(String),
}

impl Setting {
    /// The line for the settings file, as `(key, value)`.
    pub fn line(&self) -> (&'static str, String) {
        let colour = |colour: &Option<Rgb>| colour.map_or("auto".to_string(), Rgb::hex);
        match self {
            Self::Theme(choice) => ("theme", choice.name().to_string()),
            Self::GlassColor(value) => ("glass_color", colour(value)),
            Self::Accent(value) => ("accent", colour(value)),
            Self::Tint(value) => ("tint", format!("{value:.2}")),
            Self::IconSize(value) => ("icon_size", format!("{value:.0}")),
            Self::Magnification(value) => ("magnification", format!("{value:.2}")),
            Self::Clock24h(value) => ("clock_24h", value.to_string()),
            Self::Taskbar(value) => ("taskbar", value.to_string()),
            Self::TaskbarSize(value) => ("taskbar_size", format!("{value:.0}")),
            Self::TaskbarAlign(value) => ("taskbar_align", value.name().to_string()),
            Self::TaskbarOrder(value) => {
                ("taskbar_order", value.map_or("auto".to_string(), layout::order_text))
            }
            Self::Stats(value) => ("stats", value.to_string()),
            Self::Media(value) => ("media", value.to_string()),
            Self::IslandTabs(value) => ("island_tabs", value.to_string()),
            Self::WeatherCity(value) => ("weather_city", value.clone()),
            Self::WeatherUnits(value) => ("weather_units", value.name().to_string()),
            Self::FocusMinutes(value) => ("focus_minutes", value.to_string()),
            Self::BreakMinutes(value) => ("break_minutes", value.to_string()),
            Self::WallpaperFolder(value) => ("wallpaper_folder", value.clone()),
        }
    }

    pub fn apply(&self, config: &mut Config) {
        match self {
            Self::Theme(value) => config.theme = *value,
            Self::GlassColor(value) => config.glass_color = *value,
            Self::Accent(value) => config.accent = *value,
            Self::Tint(value) => config.tint = *value,
            Self::IconSize(value) => config.icon_size = *value,
            Self::Magnification(value) => config.magnification = *value,
            Self::Clock24h(value) => config.clock_24h = *value,
            Self::Taskbar(value) => config.taskbar = *value,
            Self::TaskbarSize(value) => config.taskbar_size = *value,
            Self::TaskbarAlign(value) => config.taskbar_align = *value,
            Self::TaskbarOrder(value) => config.taskbar_order = *value,
            Self::Stats(value) => config.stats = *value,
            Self::Media(value) => config.media = *value,
            Self::IslandTabs(value) => config.island_tabs = *value,
            Self::WeatherCity(value) => config.weather_city = value.clone(),
            Self::WeatherUnits(value) => config.weather_units = *value,
            Self::FocusMinutes(value) => config.focus_minutes = *value,
            Self::BreakMinutes(value) => config.break_minutes = *value,
            Self::WallpaperFolder(value) => config.wallpaper_folder = Some(value.clone()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub theme: ThemeChoice,
    pub glass_color: Option<Rgb>,
    pub accent: Option<Rgb>,
    /// The folder the wallpaper page shows, as written.
    pub wallpaper_folder: Option<String>,
    pub tint: f32,
    pub icon_size: f32,
    pub magnification: f32,
    pub clock_24h: bool,
    pub taskbar: bool,
    /// Its height at 96 DPI.
    pub taskbar_size: f32,
    pub taskbar_align: Align,
    /// The order chosen for the taskbar's pieces.
    pub taskbar_order: Option<Order>,
    /// Show the system figures, and what is playing.
    pub stats: bool,
    pub media: bool,
    /// Offer weather, to-dos, notes and a focus timer in the island.
    pub island_tabs: bool,
    /// Empty until one has been typed.
    pub weather_city: String,
    pub weather_units: Units,
    pub focus_minutes: u32,
    pub break_minutes: u32,
    /// Paths as written; expand with [`expand_env`] before use.
    pub pins: Vec<String>,
    /// Start menu groups, one `(name, path as written)` per member.
    pub groups: Vec<(String, String)>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::Auto,
            glass_color: None,
            accent: None,
            wallpaper_folder: None,
            tint: 0.45,
            icon_size: 48.0,
            magnification: 0.45,
            clock_24h: false,
            taskbar: false,
            taskbar_size: 48.0,
            taskbar_align: Align::Center,
            taskbar_order: None,
            stats: true,
            media: true,
            island_tabs: true,
            weather_city: String::new(),
            weather_units: Units::Auto,
            focus_minutes: 25,
            break_minutes: 5,
            pins: Vec::new(),
            groups: Vec::new(),
        }
    }
}

/// A path value without the quotes Explorer's "Copy as path" adds.
fn unquoted(value: &str) -> &str {
    value.trim().trim_matches('"')
}

/// The name and member of a `group` value. `|` cannot occur in a file path.
pub fn split_group(value: &str) -> Option<(&str, &str)> {
    let (name, path) = value.split_once('|')?;
    let (name, path) = (name.trim(), unquoted(path));
    (!name.is_empty() && !path.is_empty()).then_some((name, path))
}

/// What a `pin` value of a whole group starts with. No path does.
const GROUP_PIN: &str = "group:";

/// The group a pin stands for, if it is not a path.
pub fn group_pin(pin: &str) -> Option<&str> {
    pin.strip_prefix(GROUP_PIN).map(str::trim).filter(|name| !name.is_empty())
}

/// The `pin` value for the group of this name.
pub fn pin_of_group(name: &str) -> String {
    format!("{GROUP_PIN}{name}")
}

/// Members gathered by group, groups in the order they first appear.
pub fn gather(members: &[(String, String)]) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (name, path) in members {
        match groups.iter_mut().find(|(known, _)| known == name) {
            Some((_, paths)) => paths.push(path.clone()),
            None => groups.push((name.clone(), vec![path.clone()])),
        }
    }
    groups
}

/// Unknown keys and unreadable values are ignored and keep their defaults.
pub fn parse(text: &str) -> Config {
    let mut config = Config::default();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "theme" => {
                config.theme = match value {
                    "dark" => ThemeChoice::Dark,
                    "light" => ThemeChoice::Light,
                    _ => ThemeChoice::Auto,
                }
            }
            "glass_color" => config.glass_color = Rgb::parse(value),
            "accent" => config.accent = Rgb::parse(value),
            "wallpaper_folder" if !value.is_empty() => {
                config.wallpaper_folder = Some(unquoted(value).to_string());
            }
            "tint" => set_number(&mut config.tint, value, 0.0, 1.0),
            "icon_size" => set_number(&mut config.icon_size, value, 24.0, 96.0),
            "magnification" => set_number(&mut config.magnification, value, 0.0, 1.0),
            "clock_24h" => config.clock_24h = value == "true",
            "taskbar" => config.taskbar = value == "true",
            "taskbar_size" => set_number(&mut config.taskbar_size, value, 36.0, 72.0),
            "taskbar_align" => {
                config.taskbar_align = match value {
                    "left" => Align::Left,
                    _ => Align::Center,
                }
            }
            "taskbar_order" => config.taskbar_order = layout::parse_order(value),
            "stats" => config.stats = value == "true",
            "media" => config.media = value == "true",
            "island_tabs" => config.island_tabs = value == "true",
            "weather_city" => config.weather_city = value.to_string(),
            "weather_units" => {
                config.weather_units = match value {
                    "celsius" => Units::Celsius,
                    "fahrenheit" => Units::Fahrenheit,
                    _ => Units::Auto,
                }
            }
            "focus_minutes" => set_minutes(&mut config.focus_minutes, value),
            "break_minutes" => set_minutes(&mut config.break_minutes, value),
            "pin" if !value.is_empty() => config.pins.push(unquoted(value).to_string()),
            "group" => {
                if let Some((name, path)) = split_group(value) {
                    config.groups.push((name.to_string(), path.to_string()));
                }
            }
            _ => {}
        }
    }
    config
}

fn set_minutes(field: &mut u32, value: &str) {
    if let Ok(minutes) = value.parse::<u32>() {
        *field = minutes.clamp(1, 180);
    }
}

/// Returns `text` with `key` set to `value`, keeping comments and other lines.
pub fn set_value(text: &str, key: &str, value: &str) -> String {
    let setting = format!("{key} = {value}");
    let mut found = false;
    let mut lines: Vec<&str> = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|line| {
            let is_key = line.split_once('=').is_some_and(|(k, _)| k.trim() == key);
            if is_key {
                found = true;
                setting.as_str()
            } else {
                line
            }
        })
        .collect();
    if !found {
        lines.push(&setting);
    }
    lines.join("\n") + "\n"
}

/// Whether `line` sets `key`. A commented-out line does not.
fn value_of<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let (found, value) = line.trim_start_matches('\u{feff}').split_once('=')?;
    (found.trim() == key).then(|| value.trim())
}

/// Returns `text` with another `key = value` line, after the last one for the
/// same key, or at the end. For keys that repeat.
pub fn add_line(text: &str, key: &str, value: &str) -> String {
    let setting = format!("{key} = {value}");
    let mut lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().collect();
    let after = lines.iter().rposition(|line| value_of(line, key).is_some());
    lines.insert(after.map_or(lines.len(), |at| at + 1), &setting);
    lines.join("\n") + "\n"
}

/// Returns `text` with each value of a repeating `key` passed through `edit`,
/// which keeps, changes or (with `None`) removes its line.
pub fn edit_lines(text: &str, key: &str, edit: impl Fn(&str) -> Option<String>) -> String {
    let lines = text.trim_start_matches('\u{feff}').lines().filter_map(|line| {
        let Some(value) = value_of(line, key).map(unquoted) else {
            return Some(line.to_string());
        };
        let new = edit(value)?;
        Some(if new == value { line.to_string() } else { format!("{key} = {new}") })
    });
    lines.map(|line| line + "\n").collect()
}

/// Where the values of a repeating `key` are. Empty values are not counted, as
/// in [`parse`].
fn places(lines: &[&str], key: &str) -> Vec<usize> {
    (0..lines.len())
        .filter(|&at| value_of(lines[at], key).is_some_and(|value| !value.is_empty()))
        .collect()
}

/// Returns `text` with the `from`th and `to`th values of a repeating `key`
/// having swapped lines.
pub fn swap_lines(text: &str, key: &str, from: usize, to: usize) -> String {
    let mut lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().collect();
    let found = places(&lines, key);
    if let (Some(&a), Some(&b)) = (found.get(from), found.get(to)) {
        lines.swap(a, b);
    }
    lines.join("\n") + "\n"
}

/// Returns `text` with the lines of a repeating `key` put in the order of their
/// `rank`. The ranked lines trade places among themselves; lines without a rank,
/// and everything else, stay where they are.
pub fn reorder_lines(text: &str, key: &str, rank: impl Fn(&str) -> Option<usize>) -> String {
    let mut lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().collect();
    let (slots, mut ranked): (Vec<usize>, Vec<(usize, &str)>) = places(&lines, key)
        .into_iter()
        .filter_map(|at| {
            let rank = rank(unquoted(value_of(lines[at], key)?))?;
            Some((at, (rank, lines[at])))
        })
        .unzip();
    // Stable, so that lines of one rank keep their order.
    ranked.sort_by_key(|&(rank, _)| rank);
    for (at, (_, line)) in slots.into_iter().zip(ranked) {
        lines[at] = line;
    }
    lines.join("\n") + "\n"
}

/// Returns `text` without the line of the `index`th value of a repeating `key`.
pub fn remove_line(text: &str, key: &str, index: usize) -> String {
    let mut lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().collect();
    if let Some(&at) = places(&lines, key).get(index) {
        lines.remove(at);
    }
    lines.join("\n") + "\n"
}

fn set_number(slot: &mut f32, value: &str, min: f32, max: f32) {
    if let Ok(number) = value.parse::<f32>() {
        if number.is_finite() {
            *slot = number.clamp(min, max);
        }
    }
}

/// Replaces `%NAME%` using `lookup`; unknown names are left as written.
pub fn expand_env(text: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push_str(&rest[start..]);
            return out;
        };
        match lookup(&after[..end]) {
            Some(value) => out.push_str(&value),
            None => out.push_str(&rest[start..start + end + 2]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_parses() {
        let config = parse(DEFAULT_TEXT);
        assert_eq!(config.theme, ThemeChoice::Auto);
        assert_eq!(config.pins.len(), 5);
        assert_eq!(config.pins[0], "%WINDIR%\\explorer.exe");
    }

    #[test]
    fn bad_values_keep_defaults_and_numbers_are_clamped() {
        let config = parse("tint = lots\nicon_size = 4000\nnonsense\nmagnification = NaN");
        assert_eq!(config.tint, 0.45);
        assert_eq!(config.icon_size, 96.0);
        assert_eq!(config.magnification, 0.45);
    }

    #[test]
    fn set_value_replaces_or_appends() {
        let text = "# taskbar = note\ntaskbar = false\npin = a\n";
        assert_eq!(set_value(text, "taskbar", "true"), "# taskbar = note\ntaskbar = true\npin = a\n");
        assert_eq!(set_value("pin = a", "taskbar", "true"), "pin = a\ntaskbar = true\n");
        assert!(parse(&set_value(DEFAULT_TEXT, "taskbar", "true")).taskbar);
    }

    #[test]
    fn lines_are_added_beside_their_kind_and_edited_in_place() {
        let text = "# pin = note\npin = \"a\"\npin = b\n\ntheme = dark\n";
        assert_eq!(
            add_line(text, "pin", "c"),
            "# pin = note\npin = \"a\"\npin = b\npin = c\n\ntheme = dark\n"
        );
        assert_eq!(add_line("theme = dark", "pin", "c"), "theme = dark\npin = c\n");
        let kept = edit_lines(text, "pin", |path| (path != "b").then(|| path.to_string()));
        assert_eq!(kept, "# pin = note\npin = \"a\"\n\ntheme = dark\n");
        let renamed = edit_lines(text, "pin", |path| Some(path.to_uppercase()));
        assert_eq!(renamed, "# pin = note\npin = A\npin = B\n\ntheme = dark\n");
    }

    #[test]
    fn settings_write_lines_that_read_back() {
        let changes = [
            Setting::Theme(ThemeChoice::Light),
            Setting::GlassColor(Some(Rgb(1, 2, 3))),
            Setting::Accent(None),
            Setting::Tint(0.8),
            Setting::IconSize(64.0),
            Setting::Magnification(0.2),
            Setting::Clock24h(true),
            Setting::Taskbar(true),
            Setting::TaskbarSize(60.0),
            Setting::TaskbarAlign(Align::Left),
            Setting::WallpaperFolder("C:\\Pictures".to_string()),
        ];
        let mut text = DEFAULT_TEXT.to_string();
        let mut expected = parse(DEFAULT_TEXT);
        for change in &changes {
            let (key, value) = change.line();
            text = set_value(&text, key, &value);
            change.apply(&mut expected);
        }
        let read = parse(&text);
        assert_eq!(format!("{read:?}"), format!("{expected:?}"));
    }

    #[test]
    fn lines_of_one_kind_swap_places() {
        let text = "pin = a\n# pin = x\npin =\ntheme = dark\npin = b\n";
        assert_eq!(swap_lines(text, "pin", 0, 1), "pin = b\n# pin = x\npin =\ntheme = dark\npin = a\n");
        assert_eq!(swap_lines(text, "pin", 1, 2), text);
        assert_eq!(remove_line(text, "pin", 1), "pin = a\n# pin = x\npin =\ntheme = dark\n");
        assert_eq!(remove_line(text, "pin", 2), text);
    }

    #[test]
    fn ranked_lines_trade_places_and_others_stay() {
        let text = "pin = a\n# pin = x\npin = gone\ntheme = dark\npin = \"b\"\npin = c\n";
        let order = ["c", "a", "b"];
        let rank = |value: &str| order.iter().position(|&known| known == value);
        assert_eq!(
            reorder_lines(text, "pin", rank),
            "pin = c\n# pin = x\npin = gone\ntheme = dark\npin = a\npin = \"b\"\n"
        );
        // Lines of one rank, as the members of a group, stay in their own order.
        let groups = "group = A | 1\ngroup = B | 2\ngroup = A | 3\n";
        let rank = |value: &str| Some(usize::from(split_group(value)?.0 == "A"));
        assert_eq!(
            reorder_lines(groups, "group", rank),
            "group = B | 2\ngroup = A | 1\ngroup = A | 3\n"
        );
    }

    #[test]
    fn a_pin_may_stand_for_a_group() {
        assert_eq!(group_pin(&pin_of_group("Dev tools")), Some("Dev tools"));
        assert_eq!(group_pin("group:"), None);
        assert_eq!(group_pin("C:\\group:x"), None);
        let text = set_value(DEFAULT_TEXT, "taskbar_order", "system, apps, media, stats");
        assert!(parse(&text).taskbar_order.is_some());
        assert_eq!(parse(DEFAULT_TEXT).taskbar_order, None);
    }

    #[test]
    fn groups_gather_their_members() {
        let text = "group = Games | a\ngroup = Dev tools | b\ngroup =  Games|\"c\"\ngroup = nothing\ngroup = | d";
        let groups = gather(&parse(text).groups);
        assert_eq!(
            groups,
            [
                ("Games".to_string(), vec!["a".to_string(), "c".to_string()]),
                ("Dev tools".to_string(), vec!["b".to_string()]),
            ]
        );
    }

    #[test]
    fn island_settings_write_lines_that_read_back() {
        let changes = [
            Setting::Stats(false),
            Setting::Media(false),
            Setting::IslandTabs(false),
            Setting::WeatherCity("Portland, Maine".to_string()),
            Setting::WeatherUnits(Units::Fahrenheit),
            Setting::FocusMinutes(50),
            Setting::BreakMinutes(15),
        ];
        let mut text = DEFAULT_TEXT.to_string();
        let mut expected = parse(DEFAULT_TEXT);
        for change in &changes {
            let (key, value) = change.line();
            text = set_value(&text, key, &value);
            change.apply(&mut expected);
        }
        assert_eq!(format!("{:?}", parse(&text)), format!("{expected:?}"));
    }

    #[test]
    fn files_from_other_editors_are_read() {
        let text = "\u{feff}theme = light\r\n pin = \"C:\\a b.exe\" \r\nwallpaper_folder = \"D:\\p\"\r\n";
        let config = parse(text);
        assert_eq!(config.theme, ThemeChoice::Light);
        assert_eq!(config.pins, ["C:\\a b.exe"]);
        assert_eq!(config.wallpaper_folder.as_deref(), Some("D:\\p"));
    }

    #[test]
    fn minutes_are_kept_in_range() {
        let config = parse("focus_minutes = 0\nbreak_minutes = 1000");
        assert_eq!((config.focus_minutes, config.break_minutes), (1, 180));
        let config = parse("focus_minutes = soon\nbreak_minutes = -5");
        assert_eq!((config.focus_minutes, config.break_minutes), (25, 5));
    }

    #[test]
    fn expands_known_variables_only() {
        let lookup = |name: &str| (name == "A").then(|| "x".to_string());
        assert_eq!(expand_env("%A%\\%B%\\100%", lookup), "x\\%B%\\100%");
    }
}
