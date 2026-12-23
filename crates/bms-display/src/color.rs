//! Colors: 16-bit RGB565 as the LCDs take them, and the theme's roles.

use core::fmt;

/// A color in RGB565.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Rgb(pub u16);

impl Rgb {
    pub const BLACK: Self = Self(0);
    pub const WHITE: Self = Self(0xFFFF);

    /// From `0xRRGGBB`.
    pub const fn hex(v: u32) -> Self {
        let (r, g, b) = ((v >> 16) & 0xFF, (v >> 8) & 0xFF, v & 0xFF);
        Self((((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3)) as u16)
    }

    /// 8-bit red, green and blue.
    pub const fn rgb8(self) -> [u8; 3] {
        let v = self.0;
        let (r, g, b) = ((v >> 11) as u8, ((v >> 5) & 0x3F) as u8, (v & 0x1F) as u8);
        [
            (r << 3) | (r >> 2),
            (g << 2) | (g >> 4),
            (b << 3) | (b >> 2),
        ]
    }

    /// `self` with `alpha` (0..=255) of `over` on top.
    pub const fn blend(self, over: Self, alpha: u8) -> Self {
        if alpha == 255 {
            return over;
        }
        if alpha == 0 {
            return self;
        }
        // 0..=32 is as fine as the channels need, and lets all three share
        // one multiplication per color.
        let a = (alpha as u32 + 4) >> 3;
        const MASK: u32 = 0x07E0_F81F;
        const fn spread(v: u16) -> u32 {
            ((v as u32) | ((v as u32) << 16)) & MASK
        }
        let m = (spread(self.0) * (32 - a) + spread(over.0) * a) >> 5 & MASK;
        Self((m | (m >> 16)) as u16)
    }

    /// Perceived brightness, 0..=255.
    pub const fn luma(self) -> u8 {
        let [r, g, b] = self.rgb8();
        ((r as u32 * 77 + g as u32 * 150 + b as u32 * 29) >> 8) as u8
    }

    /// Reads `RRGGBB`.
    pub fn parse(s: &str) -> Option<Self> {
        if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(s, 16).ok().map(Self::hex)
    }
}

/// `RRGGBB`.
impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for c in self.rgb8() {
            write!(f, "{c:02x}")?;
        }
        Ok(())
    }
}

/// A color as picked for a block: a role the theme fills, or a fixed one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Ink {
    /// The theme's text color.
    #[default]
    Text,
    /// Quieter than text: labels, axes.
    Dim,
    Accent,
    Good,
    Warn,
    Bad,
    Custom(Rgb),
}

impl Ink {
    /// The named roles, in the order the setup app offers them.
    pub const ROLES: [Self; 6] = [
        Self::Text,
        Self::Dim,
        Self::Accent,
        Self::Good,
        Self::Warn,
        Self::Bad,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Dim => "dim",
            Self::Accent => "accent",
            Self::Good => "good",
            Self::Warn => "warn",
            Self::Bad => "bad",
            Self::Custom(_) => "",
        }
    }

    /// Reads a role's name or `RRGGBB`.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ROLES
            .into_iter()
            .find(|r| r.name() == s)
            .or_else(|| Rgb::parse(s).map(Self::Custom))
    }

    pub(crate) fn to_bytes(self) -> [u8; 3] {
        match self {
            Self::Custom(c) => {
                let [lo, hi] = c.0.to_le_bytes();
                [0xFF, lo, hi]
            }
            role => [
                Self::ROLES.iter().position(|r| *r == role).unwrap_or(0) as u8,
                0,
                0,
            ],
        }
    }

    pub(crate) fn from_bytes(b: [u8; 3]) -> Option<Self> {
        match b {
            [0xFF, lo, hi] => Some(Self::Custom(Rgb(u16::from_le_bytes([lo, hi])))),
            [role, ..] => Self::ROLES.get(usize::from(role)).copied(),
        }
    }
}

impl fmt::Display for Ink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Custom(c) => c.fmt(f),
            role => f.write_str(role.name()),
        }
    }
}

/// Colors and units for the whole screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Theme {
    /// Dark text on a light ground. On an OLED: lit ground, dark text.
    pub light: bool,
    /// Instead of the ground that comes with dark or light.
    pub background: Option<Rgb>,
    pub accent: Rgb,
    /// Temperatures in °F instead of °C.
    pub fahrenheit: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            light: false,
            background: None,
            accent: Self::ACCENT,
            fahrenheit: false,
        }
    }
}

impl Theme {
    /// The setup app's green.
    pub const ACCENT: Rgb = Rgb::hex(0x2F_D0A0);

    pub const fn palette(&self) -> Palette {
        let mut p = if self.light {
            Palette {
                ground: Rgb::hex(0xF4_F5F2),
                text: Rgb::hex(0x10_1412),
                dim: Rgb::hex(0x66_6E69),
                accent: self.accent,
                good: Rgb::hex(0x0E_8A5F),
                warn: Rgb::hex(0xB8_6A00),
                bad: Rgb::hex(0xCC_2B1D),
                card: Rgb::BLACK,
                track: Rgb::BLACK,
            }
        } else {
            Palette {
                ground: Rgb::BLACK,
                text: Rgb::hex(0xF2_F6F3),
                dim: Rgb::hex(0x8C_9992),
                accent: self.accent,
                good: Rgb::hex(0x35_D49A),
                warn: Rgb::hex(0xFF_B02E),
                bad: Rgb::hex(0xFF_5A48),
                card: Rgb::BLACK,
                track: Rgb::BLACK,
            }
        };
        if let Some(b) = self.background {
            p.ground = b;
        }
        // Mixed from the ground, so they fit any background.
        p.card = p.ground.blend(p.text, 24);
        p.track = p.ground.blend(p.text, 48);
        p
    }
}

/// A theme's colors, worked out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub ground: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    pub accent: Rgb,
    pub good: Rgb,
    pub warn: Rgb,
    pub bad: Rgb,
    /// Behind a block shown as a card.
    pub card: Rgb,
    /// The empty part of bars and gauges, and grid lines.
    pub track: Rgb,
}

impl Palette {
    pub const fn ink(&self, ink: Ink) -> Rgb {
        match ink {
            Ink::Text => self.text,
            Ink::Dim => self.dim,
            Ink::Accent => self.accent,
            Ink::Good => self.good,
            Ink::Warn => self.warn,
            Ink::Bad => self.bad,
            Ink::Custom(c) => c,
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::ToString;

    #[test]
    fn hex_roundtrip() {
        for v in [0x000000, 0xFFFFFF, 0xF80000, 0x00FC00, 0x0000F8] {
            let c = Rgb::hex(v);
            assert_eq!(Rgb::parse(&c.to_string()), Some(c));
        }
        assert_eq!(Rgb::parse("fffff"), None);
        assert_eq!(Rgb::parse("+fffff"), None);
        assert_eq!(Rgb::parse("ggffff"), None);
    }

    #[test]
    fn inks_roundtrip() {
        let inks = Ink::ROLES
            .into_iter()
            .chain([Ink::Custom(Rgb::hex(0x123456))]);
        for i in inks {
            assert_eq!(Ink::parse(&i.to_string()), Some(i));
            assert_eq!(Ink::from_bytes(i.to_bytes()), Some(i));
        }
        assert_eq!(Ink::parse("pink"), None);
        assert_eq!(Ink::from_bytes([6, 0, 0]), None);
    }

    #[test]
    fn blend_ends_and_middle() {
        let (a, b) = (Rgb::BLACK, Rgb::WHITE);
        assert_eq!(a.blend(b, 0), a);
        assert_eq!(a.blend(b, 255), b);
        let [r, g, bl] = a.blend(b, 128).rgb8();
        for c in [r, g, bl] {
            assert!((120..=136).contains(&c), "{c}");
        }
    }

    #[test]
    fn text_reads_on_both_grounds() {
        for light in [false, true] {
            let p = Theme {
                light,
                ..Theme::default()
            }
            .palette();
            for c in [p.text, p.dim, p.good, p.warn, p.bad] {
                assert!(c.luma().abs_diff(p.ground.luma()) > 80, "{c} {light}");
            }
        }
    }
}
