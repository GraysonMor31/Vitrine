//! The settings file: plain `key = value` lines, so no parser crate is needed.
//! No Windows calls.

pub const DEFAULT_TEXT: &str = "\
# Vitrine settings. Right-click the dock or island and choose Reload after saving.

# auto, dark or light
theme = auto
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

# One line per dock item: a program, shortcut, folder or file.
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

#[derive(Clone, Debug)]
pub struct Config {
    pub theme: ThemeChoice,
    pub tint: f32,
    pub icon_size: f32,
    pub magnification: f32,
    pub clock_24h: bool,
    pub taskbar: bool,
    /// Paths as written; expand with [`expand_env`] before use.
    pub pins: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::Auto,
            tint: 0.45,
            icon_size: 48.0,
            magnification: 0.45,
            clock_24h: false,
            taskbar: false,
            pins: Vec::new(),
        }
    }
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
            "tint" => set_number(&mut config.tint, value, 0.0, 1.0),
            "icon_size" => set_number(&mut config.icon_size, value, 24.0, 96.0),
            "magnification" => set_number(&mut config.magnification, value, 0.0, 1.0),
            "clock_24h" => config.clock_24h = value == "true",
            "taskbar" => config.taskbar = value == "true",
            "pin" if !value.is_empty() => config.pins.push(value.trim_matches('"').to_string()),
            _ => {}
        }
    }
    config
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
    fn expands_known_variables_only() {
        let lookup = |name: &str| (name == "A").then(|| "x".to_string());
        assert_eq!(expand_env("%A%\\%B%\\100%", lookup), "x\\%B%\\100%");
    }
}
