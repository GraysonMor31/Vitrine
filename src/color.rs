//! Colours as the settings write them, and the hue, saturation and brightness
//! the picker works in. No Windows calls.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Reads `#rrggbb`.
    pub fn parse(text: &str) -> Option<Self> {
        let digits = text.trim().strip_prefix('#')?;
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let value = u32::from_str_radix(digits, 16).ok()?;
        Some(Self((value >> 16) as u8, (value >> 8) as u8, value as u8))
    }

    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    /// Whether dark text reads better on this than light text.
    pub fn is_light(self) -> bool {
        let weighted =
            0.299 * f32::from(self.0) + 0.587 * f32::from(self.1) + 0.114 * f32::from(self.2);
        weighted > 150.0
    }

    /// Hue in degrees, saturation and brightness from 0 to 1.
    pub fn from_hsv(hue: f32, saturation: f32, value: f32) -> Self {
        let (s, v) = (saturation.clamp(0.0, 1.0), value.clamp(0.0, 1.0));
        let sector = hue.rem_euclid(360.0) / 60.0;
        let chroma = v * s;
        let middle = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
        let (r, g, b) = match sector as u32 {
            0 => (chroma, middle, 0.0),
            1 => (middle, chroma, 0.0),
            2 => (0.0, chroma, middle),
            3 => (0.0, middle, chroma),
            4 => (middle, 0.0, chroma),
            _ => (chroma, 0.0, middle),
        };
        let channel = |part: f32| ((part + v - chroma) * 255.0).round() as u8;
        Self(channel(r), channel(g), channel(b))
    }

    pub fn to_hsv(self) -> (f32, f32, f32) {
        let [r, g, b] = [self.0, self.1, self.2].map(|c| f32::from(c) / 255.0);
        let max = r.max(g).max(b);
        let chroma = max - r.min(g).min(b);
        let hue = if chroma == 0.0 {
            0.0
        } else if max == r {
            60.0 * ((g - b) / chroma).rem_euclid(6.0)
        } else if max == g {
            60.0 * ((b - r) / chroma + 2.0)
        } else {
            60.0 * ((r - g) / chroma + 4.0)
        };
        let saturation = if max == 0.0 { 0.0 } else { chroma / max };
        (hue, saturation, max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_hex() {
        assert_eq!(Rgb::parse(" #4C9aff "), Some(Rgb(0x4c, 0x9a, 0xff)));
        assert_eq!(Rgb(0x4c, 0x9a, 0xff).hex(), "#4c9aff");
        for bad in ["4c9aff", "#4c9af", "#4c9aff0", "#+c9aff", "auto", ""] {
            assert_eq!(Rgb::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn hsv_round_trips() {
        let samples = [(0, 0, 0), (255, 255, 255), (255, 0, 0), (20, 200, 90), (130, 40, 250)];
        for (r, g, b) in samples {
            let (h, s, v) = Rgb(r, g, b).to_hsv();
            assert_eq!(Rgb::from_hsv(h, s, v), Rgb(r, g, b));
        }
        assert_eq!(Rgb::from_hsv(360.0, 1.0, 1.0), Rgb(255, 0, 0));
    }

    #[test]
    fn pale_colours_take_dark_text() {
        assert!(Rgb(243, 243, 246).is_light());
        assert!(!Rgb(24, 24, 28).is_light());
        assert!(!Rgb(0, 0, 255).is_light());
    }
}
