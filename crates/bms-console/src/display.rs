//! The display's lines: `DISP` (which panel), `LAYOUT` (theme, saving) and
//! `BLOCK` (one block of the layout). A whole layout doesn't fit a line, so
//! the app reads and writes it block by block.

use core::fmt::{self, Write};

use bms_display::panel::{Panel, PanelSettings};
use bms_display::{
    Align, Block, Ink, Kind, MAX_STOPS, Metric, Rgb, Stop, Theme, parse_background, valid_text,
};
use heapless::Vec;

use crate::codec::{arg, args, decode, encode_into, parse_bool};
use crate::reply::write_list;

/// Changes to the panel settings; `None` keeps a setting as it is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct DisplayUpdate {
    /// `Some(None)` switches the display off. A new panel starts with its
    /// usual settings.
    pub panel: Option<Option<&'static Panel>>,
    pub rotation: Option<u8>,
    pub brightness: Option<u8>,
    pub invert: Option<Option<bool>>,
    pub bgr: Option<Option<bool>>,
    pub mirror: Option<bool>,
    pub offset: Option<Option<(u8, u8)>>,
    pub mhz: Option<u8>,
    pub address: Option<u8>,
    pub backlight_low: Option<bool>,
}

impl DisplayUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Sets everything.
    pub fn all(s: &PanelSettings) -> Self {
        Self {
            panel: Some(s.panel),
            rotation: Some(s.rotation),
            brightness: Some(s.brightness),
            invert: Some(s.invert),
            bgr: Some(s.bgr),
            mirror: Some(s.mirror),
            offset: Some(s.offset),
            mhz: Some(s.mhz),
            address: Some(s.address),
            backlight_low: Some(s.backlight_low),
        }
    }

    /// `settings` with these changes, if the result is valid.
    pub fn apply(&self, settings: &PanelSettings) -> Option<PanelSettings> {
        let base = match self.panel {
            Some(Some(p)) if settings.panel != Some(p) => PanelSettings::for_panel(p),
            _ => settings.clone(),
        };
        let s = PanelSettings {
            panel: self.panel.unwrap_or(base.panel),
            rotation: self.rotation.unwrap_or(base.rotation),
            brightness: self.brightness.unwrap_or(base.brightness),
            invert: self.invert.unwrap_or(base.invert),
            bgr: self.bgr.unwrap_or(base.bgr),
            mirror: self.mirror.unwrap_or(base.mirror),
            offset: self.offset.unwrap_or(base.offset),
            mhz: self.mhz.unwrap_or(base.mhz),
            address: self.address.unwrap_or(base.address),
            backlight_low: self.backlight_low.unwrap_or(base.backlight_low),
        };
        s.is_valid().then_some(s)
    }

    /// `None` if a value is malformed.
    pub(crate) fn parse(l: &str) -> Option<Self> {
        let mut u = Self::default();
        for (k, v) in args(l) {
            match k {
                "panel" if v == "none" => u.panel = Some(None),
                "panel" => u.panel = Some(Some(Panel::find(v)?)),
                "rot" => u.rotation = Some(v.parse().ok().filter(|r| *r < 4)?),
                "bright" => u.brightness = Some(v.parse().ok().filter(|b| *b <= 100)?),
                "inv" => u.invert = Some(auto(v, parse_bool)?),
                "bgr" => u.bgr = Some(auto(v, parse_bool)?),
                "mirror" => u.mirror = Some(parse_bool(v)?),
                "offset" => {
                    u.offset = Some(auto(v, |v| {
                        let (x, y) = v.split_once(',')?;
                        Some((x.parse().ok()?, y.parse().ok()?))
                    })?);
                }
                "mhz" => u.mhz = Some(v.parse().ok()?),
                "addr" => u.address = Some(u8::from_str_radix(v, 16).ok()?),
                "bl-low" => u.backlight_low = Some(parse_bool(v)?),
                _ => {}
            }
        }
        Some(u)
    }

    pub(crate) fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        if let Some(p) = self.panel {
            write!(w, " panel={}", p.map_or("none", |p| p.id))?;
        }
        if let Some(v) = self.rotation {
            write!(w, " rot={v}")?;
        }
        if let Some(v) = self.brightness {
            write!(w, " bright={v}")?;
        }
        if let Some(v) = self.invert {
            write!(w, " inv={}", Auto(v.map(u8::from)))?;
        }
        if let Some(v) = self.bgr {
            write!(w, " bgr={}", Auto(v.map(u8::from)))?;
        }
        if let Some(v) = self.mirror {
            write!(w, " mirror={}", v as u8)?;
        }
        match self.offset {
            Some(Some((x, y))) => write!(w, " offset={x},{y}")?,
            Some(None) => w.write_str(" offset=auto")?,
            None => {}
        }
        if let Some(v) = self.mhz {
            write!(w, " mhz={v}")?;
        }
        if let Some(v) = self.address {
            write!(w, " addr={v:02x}")?;
        }
        if let Some(v) = self.backlight_low {
            write!(w, " bl-low={}", v as u8)?;
        }
        Ok(())
    }
}

/// `auto`, or a value.
fn auto<T>(v: &str, parse: impl Fn(&str) -> Option<T>) -> Option<Option<T>> {
    if v == "auto" {
        Some(None)
    } else {
        parse(v).map(Some)
    }
}

struct Auto<T>(Option<T>);

impl<T: fmt::Display> fmt::Display for Auto<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(v) => v.fmt(f),
            None => f.write_str("auto"),
        }
    }
}

/// What the display is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DisplayState {
    /// No panel chosen.
    Off,
    /// A panel is chosen, but no pins for it (or for the other interface).
    NoPins,
    Running,
    /// It doesn't answer (I²C), or its interface couldn't be set up.
    Failed,
}

impl DisplayState {
    const ALL: [Self; 4] = [Self::Off, Self::NoPins, Self::Running, Self::Failed];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::NoPins => "no-pins",
            Self::Running => "running",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// The display's settings and state, as in a `DISP` line.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct DisplayStatus {
    pub settings: PanelSettings,
    pub state: DisplayState,
}

impl DisplayStatus {
    pub(crate) fn parse(l: &str) -> Option<Self> {
        Some(Self {
            settings: DisplayUpdate::parse(l)?.apply(&PanelSettings::default())?,
            state: DisplayState::parse(arg(l, "state")?)?,
        })
    }

    pub(crate) fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        DisplayUpdate::all(&self.settings).write(w)?;
        write!(w, " state={}", self.state.as_str())
    }
}

/// Changes to the layout as a whole; `None` keeps a setting as it is. They
/// show at once and last once saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LayoutUpdate {
    pub light: Option<bool>,
    /// `Some(None)`: the background that comes with dark or light.
    pub background: Option<Option<Rgb>>,
    pub accent: Option<Rgb>,
    pub fahrenheit: Option<bool>,
    /// Drops the blocks from this number on.
    pub count: Option<u8>,
    /// What to do with the layout after these changes.
    pub action: Option<LayoutAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum LayoutAction {
    Save,
    /// Back to the saved layout.
    Revert,
    /// To the layout the panel starts with (not saved yet).
    Default,
}

impl LayoutAction {
    const ALL: [Self; 3] = [Self::Save, Self::Revert, Self::Default];

    fn as_str(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::Revert => "revert",
            Self::Default => "default",
        }
    }
}

impl LayoutUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Only an action.
    pub fn action(action: LayoutAction) -> Self {
        Self {
            action: Some(action),
            ..Self::default()
        }
    }

    /// Sets the whole theme.
    pub fn theme(t: &Theme) -> Self {
        Self {
            light: Some(t.light),
            background: Some(t.background),
            accent: Some(t.accent),
            fahrenheit: Some(t.fahrenheit),
            ..Self::default()
        }
    }

    /// `theme` with these changes.
    pub fn apply(&self, theme: &Theme) -> Theme {
        Theme {
            light: self.light.unwrap_or(theme.light),
            background: self.background.unwrap_or(theme.background),
            accent: self.accent.unwrap_or(theme.accent),
            fahrenheit: self.fahrenheit.unwrap_or(theme.fahrenheit),
        }
    }

    /// `None` if a value is malformed.
    pub(crate) fn parse(l: &str) -> Option<Self> {
        let mut u = Self::default();
        for (k, v) in args(l) {
            match k {
                "light" => u.light = Some(parse_bool(v)?),
                "bg" => u.background = Some(parse_background(v)?),
                "accent" => u.accent = Some(Rgb::parse(v)?),
                "fahrenheit" => u.fahrenheit = Some(parse_bool(v)?),
                "count" => u.count = Some(v.parse().ok()?),
                "do" => {
                    let known = LayoutAction::ALL.into_iter().find(|a| a.as_str() == v);
                    u.action = Some(known?);
                }
                _ => {}
            }
        }
        Some(u)
    }

    pub(crate) fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        if let Some(v) = self.light {
            write!(w, " light={}", v as u8)?;
        }
        if let Some(v) = self.background {
            write!(w, " bg={}", Auto(v))?;
        }
        if let Some(v) = self.accent {
            write!(w, " accent={v}")?;
        }
        if let Some(v) = self.fahrenheit {
            write!(w, " fahrenheit={}", v as u8)?;
        }
        if let Some(v) = self.count {
            write!(w, " count={v}")?;
        }
        if let Some(v) = self.action {
            write!(w, " do={}", v.as_str())?;
        }
        Ok(())
    }
}

/// The layout as a whole, as in a `LAYOUT` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LayoutStatus {
    pub theme: Theme,
    /// How many blocks there are; `BLOCK n=..` reads each.
    pub count: u8,
    /// Nothing changed since the last save.
    pub saved: bool,
}

impl LayoutStatus {
    pub(crate) fn parse(l: &str) -> Option<Self> {
        let u = LayoutUpdate::parse(l)?;
        Some(Self {
            theme: u.apply(&Theme::default()),
            count: u.count?,
            saved: parse_bool(arg(l, "saved")?)?,
        })
    }

    pub(crate) fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        let u = LayoutUpdate {
            count: Some(self.count),
            ..LayoutUpdate::theme(&self.theme)
        };
        u.write(w)?;
        write!(w, " saved={}", self.saved as u8)
    }
}

/// A block's switches by name, in `flags=`.
const FLAGS: [&str; 8] = [
    "label", "unit", "value", "abs", "card", "scale", "bold", "blend",
];

fn flags(b: &Block) -> [bool; 8] {
    [
        b.label, b.unit, b.value, b.absolute, b.card, b.scale, b.bold, b.blend,
    ]
}

pub(crate) fn write_block<W: Write>(w: &mut W, n: u8, b: &Block) -> fmt::Result {
    write!(
        w,
        "BLOCK n={n} kind={} metric={} x={} y={} w={} h={} style={} align={} size={}",
        b.kind.as_str(),
        b.metric.as_str(),
        b.x,
        b.y,
        b.w,
        b.h,
        b.kind
            .styles()
            .get(usize::from(b.style))
            .unwrap_or(&"plain"),
        b.align.as_str(),
        b.size,
    )?;
    write!(
        w,
        " dec={} smooth={} every={}",
        Auto(b.decimals),
        b.smooth,
        b.every
    )?;
    let on = FLAGS.iter().zip(flags(b)).filter(|(_, on)| *on);
    write_list(w, "flags", on.map(|(name, _)| name))?;
    if let Some((lo, hi)) = b.range {
        write!(w, " range={lo},{hi}")?;
    }
    write!(w, " window={} ink={}", b.window, b.ink)?;
    if !b.stops.is_empty() {
        write_list(w, "stops", b.stops.iter().map(StopText))?;
    }
    if !b.text.is_empty() {
        w.write_str(" text=")?;
        encode_into(w, &b.text)?;
    }
    Ok(())
}

struct StopText<'a>(&'a Stop);

impl fmt::Display for StopText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.0.from, self.0.ink)
    }
}

/// Reads a block's settings; what a line leaves out is as usual for a new
/// block. `None` if a value is malformed.
pub(crate) fn parse_block(l: &str) -> Option<Block> {
    let mut b = Block {
        kind: Kind::parse(arg(l, "kind")?)?,
        ..Block::default()
    };
    for (k, v) in args(l) {
        match k {
            "metric" => b.metric = Metric::parse(v)?,
            "x" => b.x = v.parse().ok()?,
            "y" => b.y = v.parse().ok()?,
            "w" => b.w = v.parse().ok()?,
            "h" => b.h = v.parse().ok()?,
            "style" => b.style = b.kind.styles().iter().position(|s| *s == v)? as u8,
            "align" => b.align = Align::parse(v)?,
            "size" => b.size = v.parse().ok()?,
            "dec" => b.decimals = auto(v, |v| v.parse().ok())?,
            "smooth" => b.smooth = v.parse().ok()?,
            "every" => b.every = v.parse().ok()?,
            "flags" => {
                let mut on = [false; 8];
                for name in v.split(',').filter(|n| !n.is_empty()) {
                    *on.get_mut(FLAGS.iter().position(|f| *f == name)?)? = true;
                }
                [
                    b.label, b.unit, b.value, b.absolute, b.card, b.scale, b.bold, b.blend,
                ] = on;
            }
            "range" => {
                let (lo, hi) = v.split_once(',')?;
                b.range = Some((lo.parse().ok()?, hi.parse().ok()?));
            }
            "window" => b.window = v.parse().ok()?,
            "ink" => b.ink = Ink::parse(v)?,
            "stops" => b.stops = parse_stops(v)?,
            "text" => b.text = decode(v).filter(|t| valid_text(t))?,
            _ => {}
        }
    }
    Some(b)
}

fn parse_stops(v: &str) -> Option<Vec<Stop, MAX_STOPS>> {
    let mut out = Vec::new();
    for s in v.split(',').filter(|s| !s.is_empty()) {
        let (from, ink) = s.split_once(':')?;
        let stop = Stop {
            from: from.parse().ok()?,
            ink: Ink::parse(ink)?,
        };
        out.push(stop).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::{Command, Error, MAX_LINE, Reply};
    use bms_display::MAX_TEXT;
    use bms_display::panel::PANELS;

    fn command(c: Command) {
        let l = c.to_line();
        assert!(l.ends_with('\n'), "cut: {l}");
        assert_eq!(Command::parse(&l), Ok(c), "{l}");
    }

    fn reply(r: Reply) {
        let l = r.to_line();
        assert!(l.ends_with('\n'), "cut: {l}");
        assert_eq!(Reply::parse(&l), Some(r), "{l}");
    }

    #[test]
    fn panels() {
        command(Command::Display(DisplayUpdate::default()));
        command(Command::Display(DisplayUpdate {
            panel: Some(None),
            ..DisplayUpdate::default()
        }));
        for p in PANELS {
            let mut s = PanelSettings::for_panel(p);
            command(Command::Display(DisplayUpdate::all(&s)));
            s.invert = Some(true);
            s.offset = Some((82, 18));
            s.backlight_low = true;
            command(Command::Display(DisplayUpdate::all(&s)));
            reply(Reply::Display(DisplayStatus {
                settings: s,
                state: DisplayState::NoPins,
            }));
        }
        for bad in [
            "panel=tv",
            "rot=4",
            "bright=101",
            "inv=2",
            "offset=3",
            "addr=zz",
        ] {
            let l = std::format!("DISP {bad}");
            assert_eq!(Command::parse(&l), Err(Error::BadArgument), "{l}");
        }
    }

    #[test]
    fn a_new_panel_starts_as_usual() {
        let strip = Panel::find("st7789-284x76").unwrap();
        let old = PanelSettings {
            rotation: 3,
            invert: Some(true),
            ..PanelSettings::for_panel(strip)
        };
        let to = |id| DisplayUpdate {
            panel: Some(Panel::find(id)),
            ..DisplayUpdate::default()
        };
        assert_eq!(to("st7789-284x76").apply(&old), Some(old.clone()));
        let new = to("st7789-240x240").apply(&old).unwrap();
        assert_eq!((new.rotation, new.invert), (0, None));
        let bad = DisplayUpdate {
            mhz: Some(200),
            ..DisplayUpdate::default()
        };
        assert_eq!(bad.apply(&old), None);
    }

    #[test]
    fn layouts() {
        command(Command::Layout(LayoutUpdate::default()));
        for a in LayoutAction::ALL {
            command(Command::Layout(LayoutUpdate::action(a)));
        }
        let theme = Theme {
            light: true,
            background: Some(Rgb::hex(0x102030)),
            accent: Rgb::hex(0xFF8800),
            fahrenheit: true,
        };
        command(Command::Layout(LayoutUpdate::theme(&theme)));
        command(Command::Layout(LayoutUpdate::theme(&Theme::default())));
        reply(Reply::Layout(LayoutStatus {
            theme,
            count: 7,
            saved: false,
        }));
        assert_eq!(Command::parse("LAYOUT do=what"), Err(Error::BadArgument));
        assert_eq!(Command::parse("LAYOUT bg=red"), Err(Error::BadArgument));
    }

    #[test]
    fn blocks() {
        command(Command::ReadBlock(3));
        for kind in Kind::ALL {
            for style in 0..kind.styles().len() as u8 {
                let b = Block {
                    kind,
                    style,
                    ..Block::default()
                };
                command(Command::SetBlock(0, b.clone()));
                reply(Reply::Block(19, b));
            }
        }
        assert_eq!(
            Command::parse("BLOCK n=1 kind=bar w=9"),
            Ok(Command::SetBlock(
                1,
                Block {
                    kind: Kind::Bar,
                    w: 9,
                    ..Block::default()
                }
            ))
        );
        for bad in [
            "kind=bar",
            "n=1 kind=pie",
            "n=1 kind=bar style=half",
            "n=1 kind=bar flags=loud",
            "n=1 kind=bar stops=1:red",
            "n=1 kind=bar stops=1:bad,2:bad,3:bad,4:bad,5:bad",
            "n=1 kind=text text=a%0Ab",
            "n=1 kind=text text=seventeen-letters",
            "n=1 kind=bar range=5",
            "n=1 kind=bar w=300",
        ] {
            let l = std::format!("BLOCK {bad}");
            assert_eq!(Command::parse(&l), Err(Error::BadArgument), "{l}");
        }
    }

    #[test]
    fn the_longest_block_fits_a_line() {
        let stop = |from| Stop {
            from,
            ink: Ink::Custom(Rgb::hex(0xFFFFFF)),
        };
        let b = Block {
            kind: Kind::Battery,
            metric: Metric::CellSpread,
            x: 111,
            y: 111,
            w: 111,
            h: 111,
            align: Align::Center,
            size: 255,
            decimals: None,
            label: true,
            unit: true,
            value: true,
            absolute: true,
            card: true,
            scale: true,
            bold: true,
            blend: true,
            smooth: 255,
            every: 255,
            range: Some((i32::MIN, i32::MAX)),
            window: u32::MAX,
            ink: Ink::Custom(Rgb::WHITE),
            stops: [
                stop(i32::MIN),
                stop(-2_000_000_000),
                stop(-1_999_999_999),
                stop(i32::MAX),
            ]
            .into_iter()
            .collect(),
            text: core::iter::repeat_n('%', MAX_TEXT).collect(),
            ..Block::default()
        };
        let r = Reply::Block(255, b);
        assert!(r.to_line().len() < MAX_LINE, "{}", r.to_line().len());
        reply(r);
    }
}
