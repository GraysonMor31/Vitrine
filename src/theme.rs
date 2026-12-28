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
