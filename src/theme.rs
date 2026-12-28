//! Colours, following the Windows light/dark, accent and transparency settings.

use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Dwm::DwmGetColorizationColor;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::UI::Color;

use crate::color::Rgb;
use crate::config::{Config, ThemeChoice};

#[derive(Clone, Copy)]
pub struct Theme {
    /// Laid over the blurred backdrop.
    pub tint: Color,
    pub text: D2D1_COLOR_F,
    pub subtle: D2D1_COLOR_F,
    /// The bright hairline that makes the panel read as glass.
    pub rim: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    /// Behind whatever the pointer is over.
    pub hover: D2D1_COLOR_F,
}

const fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn personalize_flag(name: PCWSTR, fallback: bool) -> bool {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            name,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    if status.is_ok() {
        value != 0
    } else {
        fallback
    }
}

fn accent() -> D2D1_COLOR_F {
    let mut argb = 0u32;
    let mut opaque = BOOL::default();
    if unsafe { DwmGetColorizationColor(&mut argb, &mut opaque) }.is_err() {
        return rgba(0.0, 0.47, 0.84, 1.0);
    }
    let channel = |shift: u32| ((argb >> shift) & 0xff) as f32 / 255.0;
    rgba(channel(16), channel(8), channel(0), 1.0)
}

pub const fn color(rgb: Rgb) -> D2D1_COLOR_F {
    rgba(rgb.0 as f32 / 255.0, rgb.1 as f32 / 255.0, rgb.2 as f32 / 255.0, 1.0)
}

pub fn current(config: &Config) -> Theme {
    // A chosen glass colour decides for itself which way the text goes.
    let light = match (config.glass_color, config.theme) {
        (Some(glass), _) => glass.is_light(),
        (None, ThemeChoice::Light) => true,
        (None, ThemeChoice::Dark) => false,
        (None, ThemeChoice::Auto) => personalize_flag(w!("SystemUsesLightTheme"), false),
    };
    // With transparency effects off there is no blur, so go solid.
    let transparent = personalize_flag(w!("EnableTransparency"), true);
    let alpha = if transparent { (config.tint * 255.0) as u8 } else { 255 };
    let default = if light { Rgb(243, 243, 246) } else { Rgb(24, 24, 28) };
    let Rgb(r, g, b) = config.glass_color.unwrap_or(default);
    let tint = Color { A: alpha, R: r, G: g, B: b };
    let accent = config.accent.map_or_else(accent, color);

    if light {
        Theme {
            tint,
            text: rgba(0.08, 0.08, 0.10, 1.0),
            subtle: rgba(0.08, 0.08, 0.10, 0.62),
            rim: rgba(1.0, 1.0, 1.0, 0.65),
            accent,
            hover: rgba(0.0, 0.0, 0.0, 0.07),
        }
    } else {
        Theme {
            tint,
            text: rgba(1.0, 1.0, 1.0, 1.0),
            subtle: rgba(1.0, 1.0, 1.0, 0.66),
            rim: rgba(1.0, 1.0, 1.0, 0.18),
            accent,
            hover: rgba(1.0, 1.0, 1.0, 0.12),
        }
    }
}

impl Theme {
    /// The tint for windows whose words must stay readable: menus and the
    /// settings. Never clearer than `floor`.
    pub fn solid_tint(&self, floor: u8) -> Color {
        Color { A: self.tint.A.max(floor), ..self.tint }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn themed(change: impl FnOnce(&mut Config)) -> Theme {
        let mut config = Config::default();
        change(&mut config);
        current(&config)
    }

    #[test]
    fn a_chosen_theme_decides_the_text() {
        let dark = themed(|c| c.theme = ThemeChoice::Dark);
        let light = themed(|c| c.theme = ThemeChoice::Light);
        assert_eq!((dark.text.r, light.text.r), (1.0, 0.08));
        assert_eq!((dark.tint.R, light.tint.R), (24, 243));
    }

    #[test]
    fn a_chosen_glass_colour_wins_over_the_theme() {
        let pale = themed(|c| {
            c.theme = ThemeChoice::Dark;
            c.glass_color = Some(Rgb(240, 240, 240));
        });
        assert_eq!((pale.tint.R, pale.text.r), (240, 0.08));
    }

    #[test]
    fn opacity_and_accent_come_from_the_settings() {
        let theme = themed(|c| {
            c.tint = 0.5;
            c.accent = Some(Rgb(255, 0, 51));
        });
        // Solid when Windows has transparency effects turned off.
        assert!(theme.tint.A == 127 || theme.tint.A == 255, "{}", theme.tint.A);
        assert_eq!((theme.accent.r, theme.accent.g, theme.accent.b), (1.0, 0.0, 0.2));
        assert_eq!(theme.solid_tint(200).A, theme.tint.A.max(200));
        assert_eq!(theme.solid_tint(0).A, theme.tint.A);
    }
}
