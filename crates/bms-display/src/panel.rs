//! The displays: what each panel is, and how to talk to its controller.
//!
//! Sizes, offsets and start-up commands follow the controllers' data sheets
//! and the settings that drivers in wide use agree on (TFT_eSPI, Adafruit's
//! libraries, u8g2, mipidsi). Cheap modules differ in color order, inversion
//! and offset under one name, so [`PanelSettings`] can override those.

use onboard_web::crc32::Crc32;

use crate::canvas::Mono;
use crate::geom::Rect;

/// The chip that drives a panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Controller {
    Ssd1306,
    Sh1106,
    Sh1107,
    St7735,
    St7789,
    St7796,
    Ili9341,
    Gc9a01,
}

/// A kind of display on sale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Panel {
    /// Its name in settings and the setup protocol.
    pub id: &'static str,
    /// For people: size, controller, and the diagonal it is sold by.
    pub name: &'static str,
    pub controller: Controller,
    pub color: bool,
    pub round: bool,
    /// Pixels in the controller's own orientation.
    w: u16,
    h: u16,
    /// Where the panel starts in the controller's memory, and that memory's
    /// size: turned around, the panel starts at what is left on the far side.
    offset: (u16, u16),
    memory: (u16, u16),
    /// The way round it is usually mounted, in quarter turns.
    pub rotation: u8,
    bgr: bool,
    invert: bool,
    /// The controller scans columns the other way on this panel.
    flip: bool,
    /// SPI clock that works on hand-wired modules.
    pub mhz: u8,
}

const fn oled(
    id: &'static str,
    name: &'static str,
    controller: Controller,
    (w, h): (u16, u16),
    column: u16,
) -> Panel {
    Panel {
        id,
        name,
        controller,
        color: false,
        round: false,
        w,
        h,
        offset: (column, 0),
        memory: (0, 0),
        rotation: 0,
        bgr: false,
        invert: false,
        flip: false,
        mhz: 8,
    }
}

/// An ST7789 LCD: 240 × 320 pixels of memory, inverted, RGB.
const fn st7789(
    id: &'static str,
    name: &'static str,
    (w, h): (u16, u16),
    offset: (u16, u16),
    rotation: u8,
) -> Panel {
    Panel {
        id,
        name,
        controller: Controller::St7789,
        color: true,
        round: false,
        w,
        h,
        offset,
        memory: (240, 320),
        rotation,
        bgr: false,
        invert: true,
        flip: false,
        mhz: 40,
    }
}

/// Every panel, in the order the setup app lists them.
pub const PANELS: &[Panel] = &[
    oled(
        "ssd1306-128x64",
        "0.96\" OLED 128 × 64 (SSD1306)",
        Controller::Ssd1306,
        (128, 64),
        0,
    ),
    oled(
        "sh1106-128x64",
        "1.3\" OLED 128 × 64 (SH1106)",
        Controller::Sh1106,
        (128, 64),
        2,
    ),
    oled(
        "ssd1306-128x32",
        "0.91\" OLED 128 × 32 (SSD1306)",
        Controller::Ssd1306,
        (128, 32),
        0,
    ),
    oled(
        "ssd1306-64x32",
        "0.49\" OLED 64 × 32 (SSD1306)",
        Controller::Ssd1306,
        (64, 32),
        32,
    ),
    oled(
        "ssd1306-64x48",
        "0.66\" OLED 64 × 48 (SSD1306)",
        Controller::Ssd1306,
        (64, 48),
        32,
    ),
    oled(
        "ssd1306-72x40",
        "0.42\" OLED 72 × 40 (SSD1306)",
        Controller::Ssd1306,
        (72, 40),
        28,
    ),
    oled(
        "ssd1306-96x16",
        "0.69\" OLED 96 × 16 (SSD1306)",
        Controller::Ssd1306,
        (96, 16),
        0,
    ),
    oled(
        "sh1107-128x128",
        "1.5\" OLED 128 × 128 (SH1107)",
        Controller::Sh1107,
        (128, 128),
        0,
    ),
    Panel {
        // This panel comes with the ST7789P3, wired without inversion and
        // with blue first.
        bgr: true,
        invert: false,
        ..st7789(
            "st7789-284x76",
            "2.25\" LCD 284 × 76 (ST7789)",
            (76, 284),
            (82, 18),
            1,
        )
    },
    st7789(
        "st7789-240x240",
        "1.54\" or 1.3\" LCD 240 × 240 (ST7789)",
        (240, 240),
        (0, 0),
        0,
    ),
    st7789(
        "st7789-240x135",
        "1.14\" LCD 240 × 135 (ST7789)",
        (135, 240),
        (52, 40),
        1,
    ),
    st7789(
        "st7789-280x240",
        "1.69\" LCD 280 × 240 (ST7789)",
        (240, 280),
        (0, 20),
        1,
    ),
    st7789(
        "st7789-320x170",
        "1.9\" LCD 320 × 170 (ST7789)",
        (170, 320),
        (35, 0),
        1,
    ),
    st7789(
        "st7789-320x172",
        "1.47\" LCD 320 × 172 (ST7789)",
        (172, 320),
        (34, 0),
        1,
    ),
    st7789(
        "st7789-320x240",
        "2\" to 2.8\" LCD 320 × 240 (ST7789)",
        (240, 320),
        (0, 0),
        1,
    ),
    Panel {
        controller: Controller::Ili9341,
        bgr: true,
        invert: false,
        flip: true,
        ..st7789(
            "ili9341-320x240",
            "2.2\" to 2.8\" LCD 320 × 240 (ILI9341)",
            (240, 320),
            (0, 0),
            1,
        )
    },
    Panel {
        controller: Controller::Gc9a01,
        round: true,
        bgr: true,
        memory: (240, 240),
        ..st7789(
            "gc9a01-240x240",
            "1.28\" round LCD 240 × 240 (GC9A01)",
            (240, 240),
            (0, 0),
            0,
        )
    },
    Panel {
        controller: Controller::St7735,
        bgr: true,
        memory: (132, 162),
        mhz: 20,
        ..st7789(
            "st7735-160x80",
            "0.96\" LCD 160 × 80 (ST7735)",
            (80, 160),
            (26, 1),
            1,
        )
    },
    Panel {
        controller: Controller::St7735,
        invert: false,
        memory: (128, 160),
        mhz: 20,
        ..st7789(
            "st7735-160x128",
            "1.8\" LCD 160 × 128 (ST7735)",
            (128, 160),
            (0, 0),
            1,
        )
    },
    Panel {
        controller: Controller::St7735,
        bgr: true,
        invert: false,
        memory: (132, 132),
        mhz: 20,
        ..st7789(
            "st7735-128x128",
            "1.44\" LCD 128 × 128 (ST7735)",
            (128, 128),
            (2, 1),
            0,
        )
    },
    Panel {
        controller: Controller::St7796,
        bgr: true,
        invert: false,
        flip: true,
        memory: (320, 480),
        ..st7789(
            "st7796-480x320",
            "3.5\" LCD 480 × 320 (ST7796)",
            (320, 480),
            (0, 0),
            1,
        )
    },
];

/// Address mode bits: mirror rows, mirror columns, swap both, blue first.
const MY: u8 = 0x80;
const MX: u8 = 0x40;
const MV: u8 = 0x20;
const BGR: u8 = 0x08;

/// `a == b`, which a `const fn` can't say yet.
const fn same(mut a: &[u8], mut b: &[u8]) -> bool {
    while let ([x, a_rest @ ..], [y, b_rest @ ..]) = (a, b) {
        if *x != *y {
            return false;
        }
        (a, b) = (a_rest, b_rest);
    }
    a.is_empty() && b.is_empty()
}

impl Panel {
    /// `const`, so that a board with a built-in display names it at compile
    /// time (`board-pins`).
    pub const fn find(id: &str) -> Option<&'static Self> {
        let mut rest = PANELS;
        while let [p, more @ ..] = rest {
            if same(p.id.as_bytes(), id.as_bytes()) {
                return Some(p);
            }
            rest = more;
        }
        None
    }

    /// Width and height as drawn, after `rotation` quarter turns.
    pub const fn size(&self, rotation: u8) -> (u16, u16) {
        if rotation % 2 == 1 {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        }
    }

    /// An empty frame for an OLED.
    pub fn frame(&self, rotation: u8) -> Mono {
        Mono::new(self.w, self.h, rotation)
    }
}

/// Which display is connected, and what is special about it. No panel: the
/// display is off, as it is out of the box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct PanelSettings {
    pub panel: Option<&'static Panel>,
    /// Quarter turns clockwise from the controller's own orientation.
    pub rotation: u8,
    /// 0..=100: the backlight, or an OLED's contrast.
    pub brightness: u8,
    /// Overrides for modules that differ from the usual one of their kind.
    pub invert: Option<bool>,
    pub bgr: Option<bool>,
    /// The image comes out mirrored without this.
    pub mirror: bool,
    /// First visible column and row in the controller's memory, as the
    /// panel sits before any turn: it holds for all four rotations.
    pub offset: Option<(u8, u8)>,
    /// SPI clock; 0 for the panel's own.
    pub mhz: u8,
    /// I²C address.
    pub address: u8,
    /// The backlight is on while its pin is low.
    pub backlight_low: bool,
}

impl Default for PanelSettings {
    fn default() -> Self {
        Self::NONE
    }
}

const MAGIC: [u8; 4] = *b"BBDP";

impl PanelSettings {
    pub const MAX_MHZ: u8 = 80;
    /// Bytes in flash (a multiple of 4: flash writes whole words).
    pub const LEN: usize = 40;

    /// No display.
    const NONE: Self = Self {
        panel: None,
        rotation: 0,
        brightness: 80,
        invert: None,
        bgr: None,
        mirror: false,
        offset: None,
        mhz: 0,
        address: 0x3C,
        backlight_low: false,
    };

    /// Settings for a panel, all as usual for it.
    pub const fn for_panel(panel: &'static Panel) -> Self {
        Self {
            panel: Some(panel),
            rotation: panel.rotation,
            ..Self::NONE
        }
    }

    pub fn is_valid(&self) -> bool {
        self.rotation < 4
            && self.brightness <= 100
            && self.mhz <= Self::MAX_MHZ
            && (0x08..0x78).contains(&self.address)
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        let choice = |o: Option<bool>| o.map_or(2, u8::from);
        let id = self.panel.map_or("", |p| p.id);
        let (dx, dy) = self.offset.unwrap_or_default();
        let fields = MAGIC.into_iter().chain([
            self.rotation,
            self.brightness,
            choice(self.invert),
            choice(self.bgr),
            self.mirror.into(),
            self.offset.is_some().into(),
            dx,
            dy,
            self.mhz,
            self.address,
            self.backlight_low.into(),
            id.len() as u8,
        ]);
        for (to, v) in b.iter_mut().zip(fields.chain(id.bytes())) {
            *to = v;
        }
        let (body, end) = b.split_at_mut(Self::LEN - 4);
        end.copy_from_slice(&Crc32::of(body).to_le_bytes());
        b
    }

    /// The saved settings, or `None` for erased, foreign or damaged bytes.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let (body, crc) = b.get(..Self::LEN)?.split_last_chunk::<4>()?;
        if u32::from_le_bytes(*crc) != Crc32::of(body) {
            return None;
        }
        let (magic, rest) = body.split_first_chunk::<4>()?;
        let (fields, id) = rest.split_first_chunk::<12>()?;
        let [
            rotation,
            brightness,
            invert,
            bgr,
            mirror,
            moved,
            dx,
            dy,
            mhz,
            address,
            backlight_low,
            id_len,
        ] = *fields;
        if *magic != MAGIC {
            return None;
        }
        let choice = |v: u8| (v < 2).then_some(v == 1);
        let id = core::str::from_utf8(id.get(..usize::from(id_len))?).ok()?;
        let s = Self {
            // A panel this firmware doesn't know (after a downgrade): off.
            panel: Panel::find(id),
            rotation,
            brightness,
            invert: choice(invert),
            bgr: choice(bgr),
            mirror: mirror != 0,
            offset: (moved != 0).then_some((dx, dy)),
            mhz,
            address,
            backlight_low: backlight_low != 0,
        };
        s.is_valid().then_some(s)
    }

    /// The SPI clock to use.
    pub fn spi_mhz(&self) -> u8 {
        match (self.mhz, self.panel) {
            (0, Some(p)) => p.mhz,
            (0, None) => 1,
            (set, _) => set,
        }
    }

    /// Width and height as drawn.
    pub fn size(&self) -> Option<(u16, u16)> {
        self.panel.map(|p| p.size(self.rotation))
    }

    /// The LCD's address mode (MADCTL).
    fn address_mode(&self, p: &Panel) -> u8 {
        let turn = match self.rotation {
            0 => 0,
            1 => MX | MV,
            2 => MX | MY,
            _ => MY | MV,
        };
        let flip = if p.flip ^ self.mirror { MX } else { 0 };
        let order = if self.bgr.unwrap_or(p.bgr) { BGR } else { 0 };
        (turn ^ flip) | order
    }

    /// Where drawn pixel (0, 0) is in the LCD's memory.
    fn origin(&self, p: &Panel) -> (u16, u16) {
        let first = self.offset.map_or(p.offset, |(x, y)| (x.into(), y.into()));
        let mode = self.address_mode(p);
        let along = |mirrored: bool, offset: u16, size: u16, memory: u16| {
            if mirrored {
                memory.saturating_sub(size + offset)
            } else {
                offset
            }
        };
        let column = along(mode & MX != 0, first.0, p.w, p.memory.0);
        let row = along(mode & MY != 0, first.1, p.h, p.memory.1);
        if mode & MV != 0 {
            (row, column)
        } else {
            (column, row)
        }
    }
}

/// The wires to a display. Commands and data differ by the D/C pin on SPI
/// and by a prefix on I²C.
#[allow(
    async_fn_in_trait,
    reason = "used by one task on one executor; nothing needs Send"
)]
pub trait Bus {
    type Error;

    async fn command(&mut self, bytes: &[u8]) -> Result<(), Self::Error>;
    async fn data(&mut self, bytes: &[u8]) -> Result<(), Self::Error>;
    async fn wait_ms(&mut self, ms: u32);
}

/// A command and its data; after it, a pause in milliseconds.
type Step = (u8, &'static [u8], u32);

const SLEEP_OUT: Step = (0x11, &[], 120);

/// The round GC9A01's power and gamma setup, as its maker supplies it. Most
/// of these registers are undocumented.
#[rustfmt::skip]
const GC9A01: &[Step] = &[
    (0xEF, &[], 0), (0xEB, &[0x14], 0), (0xFE, &[], 0), (0xEF, &[], 0), (0xEB, &[0x14], 0),
    (0x84, &[0x40], 0), (0x85, &[0xFF], 0), (0x86, &[0xFF], 0), (0x87, &[0xFF], 0),
    (0x88, &[0x0A], 0), (0x89, &[0x21], 0), (0x8A, &[0x00], 0), (0x8B, &[0x80], 0),
    (0x8C, &[0x01], 0), (0x8D, &[0x01], 0), (0x8E, &[0xFF], 0), (0x8F, &[0xFF], 0),
    (0xB6, &[0x00, 0x20], 0),
    (0x90, &[0x08, 0x08, 0x08, 0x08], 0), (0xBD, &[0x06], 0), (0xBC, &[0x00], 0),
    (0xFF, &[0x60, 0x01, 0x04], 0), (0xC3, &[0x13], 0), (0xC4, &[0x13], 0), (0xC9, &[0x22], 0),
    (0xBE, &[0x11], 0), (0xE1, &[0x10, 0x0E], 0), (0xDF, &[0x20, 0x0C, 0x02], 0),
    (0xF0, &[0x45, 0x09, 0x08, 0x08, 0x26, 0x2A], 0),
    (0xF1, &[0x43, 0x70, 0x72, 0x36, 0x37, 0x6F], 0),
    (0xF2, &[0x45, 0x09, 0x08, 0x08, 0x26, 0x2A], 0),
    (0xF3, &[0x43, 0x70, 0x72, 0x36, 0x37, 0x6F], 0),
    (0xED, &[0x18, 0x0B], 0), (0xAE, &[0x77], 0), (0xCD, &[0x63], 0),
    (0x70, &[0x07, 0x07, 0x04, 0x0E, 0x0F, 0x09, 0x07, 0x08, 0x03], 0),
    (0xE8, &[0x34], 0),
    (0x62, &[0x18, 0x0D, 0x71, 0xED, 0x70, 0x70, 0x18, 0x0F, 0x71, 0xEF, 0x70, 0x70], 0),
    (0x63, &[0x18, 0x11, 0x71, 0xF1, 0x70, 0x70, 0x18, 0x13, 0x71, 0xF3, 0x70, 0x70], 0),
    (0x64, &[0x28, 0x29, 0xF1, 0x01, 0xF1, 0x00, 0x07], 0),
    (0x66, &[0x3C, 0x00, 0xCD, 0x67, 0x45, 0x45, 0x10, 0x00, 0x00, 0x00], 0),
    (0x67, &[0x00, 0x3C, 0x00, 0x00, 0x00, 0x01, 0x54, 0x10, 0x32, 0x98], 0),
    (0x74, &[0x10, 0x85, 0x80, 0x00, 0x00, 0x4E, 0x00], 0), (0x98, &[0x3E, 0x07], 0),
    SLEEP_OUT,
];

/// Frame rate, power and gamma for the ST7735.
#[rustfmt::skip]
const ST7735: &[Step] = &[
    SLEEP_OUT,
    (0xB1, &[0x05, 0x3A, 0x3A], 0), (0xB2, &[0x05, 0x3A, 0x3A], 0),
    (0xB3, &[0x05, 0x3A, 0x3A, 0x05, 0x3A, 0x3A], 0), (0xB4, &[0x03], 0),
    (0xC0, &[0x62, 0x02, 0x04], 0), (0xC1, &[0xC0], 0), (0xC2, &[0x0D, 0x00], 0),
    (0xC3, &[0x8D, 0x6A], 0), (0xC4, &[0x8D, 0xEE], 0), (0xC5, &[0x0E], 0),
    (0xE0, &[0x10, 0x0E, 0x02, 0x03, 0x0E, 0x07, 0x02, 0x07,
             0x0A, 0x12, 0x27, 0x37, 0x00, 0x0D, 0x0E, 0x10], 0),
    (0xE1, &[0x10, 0x0E, 0x03, 0x03, 0x0F, 0x06, 0x02, 0x08,
             0x0A, 0x13, 0x26, 0x36, 0x00, 0x0D, 0x0E, 0x10], 0),
];

/// The others start with usable settings.
const PLAIN: &[Step] = &[SLEEP_OUT];

/// Starts the display after its reset. It shows nothing until the first
/// pixels are sent and [`show`] is called.
pub async fn start<B: Bus>(bus: &mut B, s: &PanelSettings) -> Result<(), B::Error> {
    let Some(p) = s.panel else { return Ok(()) };
    if !p.color {
        return start_oled(bus, p).await;
    }
    // Software reset, for modules without a wired RST pin.
    bus.command(&[0x01]).await?;
    bus.wait_ms(150).await;
    let steps = match p.controller {
        Controller::Gc9a01 => GC9A01,
        Controller::St7735 => ST7735,
        _ => PLAIN,
    };
    for (command, data, pause) in steps {
        bus.command(&[*command]).await?;
        if !data.is_empty() {
            bus.data(data).await?;
        }
        if *pause > 0 {
            bus.wait_ms(*pause).await;
        }
    }
    bus.command(&[0x36]).await?;
    bus.data(&[s.address_mode(p)]).await?;
    // 16 bits per pixel.
    bus.command(&[0x3A]).await?;
    bus.data(&[0x55]).await?;
    let invert = s.invert.unwrap_or(p.invert);
    bus.command(&[if invert { 0x21 } else { 0x20 }]).await?;
    bus.command(&[0x13]).await
}

async fn start_oled<B: Bus>(bus: &mut B, p: &Panel) -> Result<(), B::Error> {
    let rows = (p.h - 1) as u8;
    bus.command(&[0xAE]).await?;
    if p.controller == Controller::Sh1107 {
        bus.command(&[0xDC, 0x00, 0x20, 0xA0, 0xC0, 0xA8, rows])
            .await?;
        bus.command(&[0xD5, 0x50, 0xD9, 0x22, 0xDB, 0x35]).await?;
        return bus.command(&[0xA4]).await;
    }
    // Clock, rows, no offset, first line 0, charge pump on.
    bus.command(&[0xD5, 0x80, 0xA8, rows, 0xD3, 0x00, 0x40, 0x8D, 0x14])
        .await?;
    if p.controller == Controller::Ssd1306 {
        // Page addressing. The SH1106 knows nothing else.
        bus.command(&[0x20, 0x02]).await?;
    }
    if (p.w, p.h) == (72, 40) {
        // This panel lacks the resistor that sets the LEDs' current.
        bus.command(&[0xAD, 0x30]).await?;
    }
    // Connector at the top: both scan directions reversed.
    bus.command(&[0xA1, 0xC8]).await?;
    let pins = if matches!((p.w, p.h), (128, 32) | (96, 16)) {
        0x02
    } else {
        0x12
    };
    bus.command(&[0xDA, pins, 0xD9, 0xF1, 0xDB, 0x20, 0x2E, 0xA4])
        .await
}

/// Switches the display on, or off (it keeps its picture).
pub async fn show<B: Bus>(bus: &mut B, p: &Panel, on: bool) -> Result<(), B::Error> {
    let command = match (p.color, on) {
        (true, true) => 0x29,
        (true, false) => 0x28,
        (false, true) => 0xAF,
        (false, false) => 0xAE,
    };
    bus.command(&[command]).await
}

/// Applies what can change while an OLED runs: contrast and inversion. An
/// LCD's brightness is its backlight, which isn't on this bus.
pub async fn tune_oled<B: Bus>(bus: &mut B, s: &PanelSettings) -> Result<(), B::Error> {
    let contrast = (u32::from(s.brightness.min(100)) * 255 / 100) as u8;
    let invert = 0xA6 | u8::from(s.invert.unwrap_or(false));
    bus.command(&[0x81, contrast, invert]).await
}

/// Points an LCD at `area`; the next data is its pixels, row by row.
pub async fn window<B: Bus>(bus: &mut B, s: &PanelSettings, area: Rect) -> Result<(), B::Error> {
    let Some(p) = s.panel else { return Ok(()) };
    let (x, y) = s.origin(p);
    let ends = |from: i32, len: i32, offset: u16| {
        let a = from.max(0) as u16 + offset;
        let b = a + (len.max(1) - 1) as u16;
        let ([a1, a0], [b1, b0]) = (a.to_be_bytes(), b.to_be_bytes());
        [a1, a0, b1, b0]
    };
    bus.command(&[0x2A]).await?;
    bus.data(&ends(area.x, area.w, x)).await?;
    bus.command(&[0x2B]).await?;
    bus.data(&ends(area.y, area.h, y)).await?;
    bus.command(&[0x2C]).await
}

/// Sends the pages of an OLED frame that differ from the last one sent.
/// `last` is `None` right after the start.
pub async fn send_frame<B: Bus>(
    bus: &mut B,
    p: &Panel,
    frame: &Mono,
    last: Option<&Mono>,
) -> Result<(), B::Error> {
    let column = p.offset.0 as u8;
    for page in 0..frame.pages() {
        let bytes = frame.page(page);
        if last.is_some_and(|l| l.page(page) == bytes) {
            continue;
        }
        let at = [0xB0 | page, column & 0x0F, 0x10 | (column >> 4)];
        bus.command(&at).await?;
        bus.data(bytes).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::canvas::Canvas;
    use crate::color::Rgb;
    use core::future::Future;
    use core::pin::pin;
    use core::task::{Context, Poll, Waker};
    use std::vec::Vec;

    /// Nothing here ever waits.
    fn run<F: Future>(f: F) -> F::Output {
        match pin!(f).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(v) => v,
            Poll::Pending => panic!("the test bus never waits"),
        }
    }

    #[derive(Default)]
    struct Log(Vec<(char, Vec<u8>)>);

    impl Bus for Log {
        type Error = core::convert::Infallible;
        async fn command(&mut self, b: &[u8]) -> Result<(), Self::Error> {
            self.0.push(('c', b.to_vec()));
            Ok(())
        }
        async fn data(&mut self, b: &[u8]) -> Result<(), Self::Error> {
            self.0.push(('d', b.to_vec()));
            Ok(())
        }
        async fn wait_ms(&mut self, _: u32) {}
    }

    fn settings(id: &str) -> PanelSettings {
        PanelSettings::for_panel(Panel::find(id).unwrap())
    }

    /// Room for an id in the saved settings.
    const ID_LEN: usize = PanelSettings::LEN - 4 - 12 - 4;

    #[test]
    fn ids_fit_and_are_unique() {
        for (i, p) in PANELS.iter().enumerate() {
            assert!(p.id.len() <= ID_LEN);
            assert_eq!(Panel::find(p.id), Some(p));
            assert_eq!(PANELS.iter().position(|q| q.id == p.id), Some(i));
            // The id names the size as mounted.
            let (w, h) = p.size(p.rotation);
            assert!(p.id.ends_with(&std::format!("-{w}x{h}")), "{}", p.id);
        }
    }

    #[test]
    fn settings_roundtrip() {
        for p in PANELS {
            let mut s = PanelSettings::for_panel(p);
            s.invert = Some(false);
            s.bgr = Some(true);
            s.offset = Some((82, 18));
            s.mhz = 27;
            s.backlight_low = true;
            assert_eq!(PanelSettings::from_bytes(&s.to_bytes()), Some(s));
        }
        let off = PanelSettings::default();
        assert_eq!(PanelSettings::from_bytes(&off.to_bytes()), Some(off));
        assert_eq!(PanelSettings::from_bytes(&[0xFF; 40]), None);
        let mut b = settings("st7789-284x76").to_bytes();
        b[17] ^= 1;
        assert_eq!(PanelSettings::from_bytes(&b), None);
    }

    /// Offsets as TFT_eSPI and Adafruit's drivers have them, by address mode.
    #[test]
    fn origins_follow_the_rotation() {
        let at = |id: &str, rotation: u8| {
            let s = PanelSettings {
                rotation,
                ..settings(id)
            };
            let p = s.panel.unwrap();
            (s.address_mode(p), s.origin(p))
        };
        assert_eq!(at("st7789-284x76", 1), (MX | MV | BGR, (18, 82)));
        assert_eq!(at("st7789-284x76", 3), (MY | MV | BGR, (18, 82)));
        assert_eq!(at("st7789-284x76", 0), (BGR, (82, 18)));
        assert_eq!(at("st7789-240x240", 0), (0, (0, 0)));
        assert_eq!(at("st7789-240x240", 2), (MX | MY, (0, 80)));
        assert_eq!(at("st7789-240x240", 3), (MY | MV, (80, 0)));
        assert_eq!(at("st7789-240x135", 1), (MX | MV, (40, 53)));
        assert_eq!(at("st7789-240x135", 3), (MY | MV, (40, 52)));
        assert_eq!(at("ili9341-320x240", 0), (MX | BGR, (0, 0)));
        assert_eq!(at("ili9341-320x240", 1), (MV | BGR, (0, 0)));
        assert_eq!(at("st7735-160x80", 1), (MX | MV | BGR, (1, 26)));
        assert_eq!(at("st7735-128x128", 2).1, (2, 3));
    }

    /// Every LCD can be mounted all four ways round: each turn has its own
    /// address mode, a quarter turn swaps width and height, and the picture
    /// stays inside the controller's memory.
    #[test]
    fn every_lcd_turns_all_four_ways() {
        for p in PANELS.iter().filter(|p| p.color) {
            let mut modes = Vec::new();
            for rotation in 0..4 {
                let s = PanelSettings {
                    rotation,
                    ..PanelSettings::for_panel(p)
                };
                assert!(s.is_valid(), "{} turned {rotation}", p.id);
                let turned = rotation % 2 == 1;
                let (w, h) = s.size().unwrap();
                assert_eq!((w, h), if turned { (p.h, p.w) } else { (p.w, p.h) });
                let (x, y) = s.origin(p);
                let (columns, rows) = if turned {
                    (p.memory.1, p.memory.0)
                } else {
                    p.memory
                };
                assert!(
                    x + w <= columns && y + h <= rows,
                    "{} turned {rotation}: {w} x {h} at {x}, {y}",
                    p.id
                );
                modes.push(s.address_mode(p) & (MX | MY | MV));
            }
            modes.sort_unstable();
            modes.dedup();
            assert_eq!(modes.len(), 4, "{}", p.id);
        }
    }

    /// A module whose glass sits elsewhere in memory is corrected once: the
    /// correction turns with the picture.
    #[test]
    fn an_offset_override_holds_for_every_rotation() {
        for p in PANELS.iter().filter(|p| p.color) {
            for rotation in 0..4 {
                let usual = PanelSettings {
                    rotation,
                    ..PanelSettings::for_panel(p)
                };
                // The panel's own offset, typed in by hand, changes nothing.
                let same = PanelSettings {
                    offset: Some((p.offset.0 as u8, p.offset.1 as u8)),
                    ..usual.clone()
                };
                assert_eq!(
                    same.origin(p),
                    usual.origin(p),
                    "{} turned {rotation}",
                    p.id
                );
            }
        }
        // One column further in, seen from each side.
        let at = |rotation| {
            let s = PanelSettings {
                rotation,
                offset: Some((83, 18)),
                ..settings("st7789-284x76")
            };
            s.origin(s.panel.unwrap())
        };
        assert_eq!(
            [at(0), at(1), at(2), at(3)],
            [(83, 18), (18, 81), (81, 18), (18, 83)]
        );
    }

    #[test]
    fn overrides_win() {
        let s = PanelSettings {
            offset: Some((5, 7)),
            bgr: Some(false),
            invert: Some(true),
            mirror: true,
            ..settings("st7789-284x76")
        };
        let p = s.panel.unwrap();
        // Rows and columns swapped, neither mirrored.
        assert_eq!(s.address_mode(p), MV);
        assert_eq!(s.origin(p), (7, 5));
        let mut log = Log::default();
        run(start(&mut log, &s)).unwrap();
        assert!(log.0.contains(&('c', std::vec![0x21])));
        assert!(!log.0.contains(&('c', std::vec![0x20])));
    }

    #[test]
    fn window_covers_the_area() {
        let mut log = Log::default();
        let s = settings("st7789-284x76");
        run(window(&mut log, &s, Rect::new(0, 0, 284, 76))).unwrap();
        let bytes = [
            ('c', std::vec![0x2A]),
            ('d', std::vec![0, 18, 1, 45]), // 18..=301
            ('c', std::vec![0x2B]),
            ('d', std::vec![0, 82, 0, 157]),
            ('c', std::vec![0x2C]),
        ];
        assert_eq!(log.0, bytes);
    }

    #[test]
    fn oled_sends_only_changed_pages() {
        let s = settings("sh1106-128x64");
        let p = s.panel.unwrap();
        let before = p.frame(0);
        let mut now = before.clone();
        now.fill(Rect::new(3, 17, 1, 1), Rgb::WHITE);
        let mut log = Log::default();
        run(send_frame(&mut log, p, &now, Some(&before))).unwrap();
        assert_eq!(log.0.len(), 2);
        // Page 2, from column 2 on: the SH1106 has 132 columns.
        assert_eq!(log.0[0], ('c', std::vec![0xB2, 0x02, 0x10]));
        assert_eq!(log.0[1].1[3], 0b10);
        log.0.clear();
        run(send_frame(&mut log, p, &now, None)).unwrap();
        assert_eq!(log.0.len(), 16);
    }

    #[test]
    fn every_panel_starts() {
        for p in PANELS {
            let mut log = Log::default();
            let s = PanelSettings::for_panel(p);
            run(start(&mut log, &s)).unwrap();
            run(show(&mut log, p, true)).unwrap();
            let last = log.0.last().unwrap();
            assert_eq!(last.1, [if p.color { 0x29 } else { 0xAF }]);
        }
    }
}
