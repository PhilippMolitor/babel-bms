//! The optional display: a small OLED or color LCD that shows the pack.
//!
//! What it shows and how it is drawn is in the `bms-display` crate; here are
//! the wires. LCDs and some OLEDs are on SPI, most OLEDs on I²C. An LCD
//! frame doesn't fit in RAM, so it is drawn and sent in bands.
//!
//! Panel settings and layout come from flash and change from the setup app
//! (`DISP`, `LAYOUT` and `BLOCK` commands). Layout changes show at once, and
//! are saved when the app says so. RAM for drawing is taken only while a
//! panel is chosen.

use alloc::boxed::Box;
use alloc::vec::Vec;

use bms_console::{
    DisplayState, DisplayStatus, DisplayUpdate, LayoutAction, LayoutStatus, LayoutUpdate, Reply,
};
use bms_display::panel::{self, Bus, Panel, PanelSettings};
use bms_display::{Band, Block, Engine, Layout, Mono, defaults};
use board_pins::DisplayPins;
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Ticker, Timer, with_timeout};
use esp_hal::Async;
use esp_hal::gpio::{AnyPin, DriveMode, Level, Output, OutputConfig};
use esp_hal::i2c::master::{self as i2c, I2c, Operation};
use esp_hal::ledc::channel::{self as pwm, ChannelIFace};
use esp_hal::ledc::timer::{self, TimerIFace};
use esp_hal::ledc::{LSGlobalClkSource, Ledc, LowSpeed};
use esp_hal::peripherals::{DMA_CH0, I2C0, LEDC, SPI2};
use esp_hal::spi;
use esp_hal::spi::master::{Spi, SpiDma};
use esp_hal::time::Rate;

use crate::board::PINS as BOARD;
use crate::console;
use crate::log::{info, warn};
use crate::pins::take;
use crate::storage::STORAGE;

/// How often values are smoothed and changes drawn: the unit of a block's
/// update rate.
const TICK: Duration = Duration::from_millis(100);
/// Pixels of an LCD sent at once: 14 rows of the 284 pixel wide one.
const BAND_BYTES: usize = 8 * 1024;
/// How long to wait before trying a display again that didn't answer.
const RETRY: Duration = Duration::from_secs(5);

/// What the display can use of the chip.
pub struct Peripherals {
    pub spi: SPI2<'static>,
    pub dma: DMA_CH0<'static>,
    pub i2c: I2C0<'static>,
    pub ledc: LEDC<'static>,
}

/// A command from the setup app.
pub enum Ask {
    Panel(DisplayUpdate),
    Layout(LayoutUpdate),
    Read(u8),
    Set(u8, Block),
}

static ASKS: Channel<CriticalSectionRawMutex, Ask, 2> = Channel::new();

/// Queues a command; `Err` when the queue is full.
pub fn command(ask: Ask) -> Result<(), ()> {
    ASKS.try_send(ask).map_err(|_| ())
}

/// The panel, and what is on it.
struct Screen {
    settings: PanelSettings,
    state: DisplayState,
    /// While a panel is chosen.
    engine: Option<Box<Engine>>,
    /// The layout is as it is in flash.
    saved: bool,
}

/// What a command means for a display that is running.
#[derive(PartialEq, Eq)]
enum Change {
    /// Nothing beyond what the engine already knows.
    None,
    Brightness,
    /// Set up the display again.
    Restart,
}

impl Screen {
    async fn load() -> Self {
        let saved = match STORAGE.lock().await.as_mut() {
            Some(s) => s.load_panel(),
            None => PanelSettings::default(),
        };
        // A display built into the board needs no choosing.
        let settings = BOARD.panel(saved);
        let mut screen = Self {
            settings,
            state: DisplayState::Off,
            engine: None,
            saved: true,
        };
        screen.fit().await;
        screen
    }

    /// Makes the engine match the panel: gone without one, and with a layout
    /// for its size.
    async fn fit(&mut self) {
        let Some((panel, size)) = self.settings.panel.zip(self.settings.size()) else {
            self.engine = None;
            return;
        };
        if self.engine.as_ref().is_some_and(|e| e.size() == size) {
            return;
        }
        let layout = saved_layout(size).await;
        self.engine = Some(engine(panel, size, layout));
        self.saved = true;
    }

    fn layout_status(&self) -> Reply {
        match &self.engine {
            Some(e) => Reply::Layout(LayoutStatus {
                theme: e.layout().theme,
                count: e.layout().blocks.len() as u8,
                saved: self.saved,
            }),
            None => Reply::error("no display chosen"),
        }
    }

    /// Carries out a command and answers it.
    async fn answer(&mut self, ask: Ask) -> Change {
        let (reply, change) = match ask {
            Ask::Panel(u) => return self.set_panel(&u).await,
            Ask::Layout(u) => (self.set_layout(&u).await, Change::None),
            Ask::Read(n) => (self.block(n), Change::None),
            Ask::Set(n, block) => (self.set_block(n, block), Change::None),
        };
        console::reply(reply);
        change
    }

    fn block(&self, n: u8) -> Reply {
        let blocks = self.engine.as_ref().map(|e| &e.layout().blocks);
        match blocks.and_then(|b| b.get(usize::from(n))) {
            Some(b) => Reply::Block(n, b.clone()),
            None => Reply::error("no such block"),
        }
    }

    fn set_block(&mut self, n: u8, block: Block) -> Reply {
        let Some(e) = &mut self.engine else {
            return Reply::error("no display chosen");
        };
        if !e.set_block(usize::from(n), block) {
            return Reply::error("this block doesn't fit");
        }
        self.saved = false;
        self.block(n)
    }

    async fn set_panel(&mut self, u: &DisplayUpdate) -> Change {
        let Some(new) = u.apply(&self.settings) else {
            console::reply(Reply::error("bad display settings"));
            return Change::None;
        };
        if !BOARD.allows_panel(&new) {
            console::reply(Reply::error("the display is built in"));
            return Change::None;
        }
        if new == self.settings {
            console::reply(self.status());
            return Change::None;
        }
        let saved = match STORAGE.lock().await.as_mut() {
            Some(s) => s.save_panel(&new),
            None => false,
        };
        if !saved {
            console::reply(Reply::error("saving the display settings failed"));
            return Change::None;
        }
        let dimmed = PanelSettings {
            brightness: new.brightness,
            ..self.settings.clone()
        };
        let change = if dimmed == new {
            Change::Brightness
        } else {
            Change::Restart
        };
        self.settings = new;
        if change == Change::Brightness {
            console::reply(self.status());
        } else {
            // Answered once it runs, or doesn't: failing again is news too.
            self.state = DisplayState::Off;
            self.fit().await;
        }
        change
    }

    async fn set_layout(&mut self, u: &LayoutUpdate) -> Reply {
        let Some(size) = self.engine.as_ref().map(|e| e.size()) else {
            return Reply::error("no display chosen");
        };
        if u.action == Some(LayoutAction::Revert) {
            let layout = saved_layout(size).await;
            self.load_layout(layout);
            self.saved = true;
            return self.layout_status();
        }
        if u.action == Some(LayoutAction::Default) {
            self.load_layout(None);
            self.saved = false;
        }
        let Some(e) = &mut self.engine else {
            return Reply::error("no display chosen");
        };
        let theme = u.apply(&e.layout().theme);
        if theme != e.layout().theme {
            e.set_theme(theme);
            self.saved = false;
        }
        if let Some(count) = u.count
            && usize::from(count) < e.layout().blocks.len()
        {
            e.truncate(count.into());
            self.saved = false;
        }
        if u.action == Some(LayoutAction::Save) && !self.saved {
            self.saved = match STORAGE.lock().await.as_mut() {
                Some(s) => s.save_layout(e.layout(), size),
                None => false,
            };
            if !self.saved {
                return Reply::error("saving the layout failed");
            }
        }
        self.layout_status()
    }

    /// Puts `layout`, or the panel's default, on the screen.
    #[allow(
        clippy::large_stack_frames,
        reason = "a layout is over 1 KiB; loaded only from the setup app"
    )]
    #[inline(never)]
    fn load_layout(&mut self, layout: Option<Layout>) {
        if let (Some(e), Some(p)) = (&mut self.engine, self.settings.panel) {
            let (w, h) = e.size();
            e.load(layout.unwrap_or_else(|| defaults::layout(w, h, p.color, p.round)));
        }
    }

    fn status(&self) -> Reply {
        Reply::Display(DisplayStatus {
            settings: self.settings.clone(),
            state: self.state,
        })
    }

    /// Reports a new state, also when a command waits for its answer.
    fn enter(&mut self, state: DisplayState) {
        self.state = state;
        console::reply(self.status());
    }
}

async fn saved_layout(size: (u16, u16)) -> Option<Layout> {
    STORAGE.lock().await.as_mut()?.load_layout(size)
}

#[allow(
    clippy::large_stack_frames,
    reason = "built once per panel, on its way to the heap"
)]
#[inline(never)]
fn engine(p: &Panel, (w, h): (u16, u16), layout: Option<Layout>) -> Box<Engine> {
    let layout = layout.unwrap_or_else(|| defaults::layout(w, h, p.color, p.round));
    Box::new(Engine::new(w, h, p.color, layout))
}

#[embassy_executor::task]
pub async fn display_task(mut p: Peripherals, wires: Option<DisplayPins>) {
    let mut screen = Screen::load().await;
    loop {
        let Some(panel) = screen.settings.panel else {
            screen.enter(DisplayState::Off);
            until_restart(&mut screen).await;
            continue;
        };
        // Taken again for every try; the last one is done with them.
        let ran = match wires {
            Some(DisplayPins::Spi {
                sclk,
                mosi,
                dc,
                cs,
                rst,
                bl,
            }) => {
                let mode = match cs {
                    Some(_) => spi::Mode::_0,
                    // Modules without a CS pin have it tied low, and the
                    // ST7789 then needs a clock that rests high.
                    None => spi::Mode::_3,
                };
                let config = spi::master::Config::default()
                    .with_frequency(Rate::from_mhz(screen.settings.spi_mhz().into()))
                    .with_mode(mode);
                let bus = match Spi::new(p.spi.reborrow(), config) {
                    Ok(spi) => SpiBus {
                        spi: spi
                            .with_sck(take(sclk))
                            .with_mosi(take(mosi))
                            .with_dma(p.dma.reborrow())
                            .into_async(),
                        dc: Output::new(take(dc), Level::Low, OutputConfig::default()),
                        cs: cs
                            .map(|cs| Output::new(take(cs), Level::High, OutputConfig::default())),
                    },
                    Err(e) => {
                        warn!("display: SPI: {}", e);
                        failed(&mut screen).await;
                        continue;
                    }
                };
                let (rst, bl) = (rst.map(take), bl.map(take));
                run(bus, rst, bl, p.ledc.reborrow(), &mut screen, panel).await
            }
            // LCDs have no I²C.
            Some(DisplayPins::I2c { sda, scl, rst }) if !panel.color => {
                let config = i2c::Config::default().with_frequency(Rate::from_khz(400));
                let bus = match I2c::new(p.i2c.reborrow(), config) {
                    Ok(i2c) => I2cBus {
                        i2c: i2c.with_sda(take(sda)).with_scl(take(scl)).into_async(),
                        address: screen.settings.address,
                    },
                    Err(e) => {
                        warn!("display: I2C: {}", e);
                        failed(&mut screen).await;
                        continue;
                    }
                };
                let rst = rst.map(take);
                run(bus, rst, None, p.ledc.reborrow(), &mut screen, panel).await
            }
            _ => {
                screen.enter(DisplayState::NoPins);
                until_restart(&mut screen).await;
                continue;
            }
        };
        if ran.is_err() {
            failed(&mut screen).await;
        }
    }
}

/// Answers commands until one asks for a restart.
async fn until_restart(screen: &mut Screen) {
    while screen.answer(ASKS.receive().await).await != Change::Restart {}
}

/// Tells the app, then waits a little before the next try.
async fn failed(screen: &mut Screen) {
    if screen.state != DisplayState::Failed {
        warn!("the display doesn't answer");
        screen.enter(DisplayState::Failed);
    }
    let _ = with_timeout(RETRY, until_restart(screen)).await;
}

/// The display failed; the reason is in the log.
struct Failed;

/// Runs the display until its settings change.
async fn run<B: Bus<Error: defmt::Format + core::fmt::Debug>>(
    mut bus: B,
    rst: Option<AnyPin<'static>>,
    backlight: Option<AnyPin<'static>>,
    ledc: LEDC<'_>,
    screen: &mut Screen,
    panel: &'static Panel,
) -> Result<(), Failed> {
    // Off until there is a picture.
    let mut pwm = Ledc::new(ledc);
    pwm.set_global_slow_clock(LSGlobalClkSource::APBClk);
    let mut clock = pwm.timer::<LowSpeed>(timer::Number::Timer0);
    let configured = clock.configure(timer::config::Config {
        duty: timer::config::Duty::Duty8Bit,
        clock_source: timer::LSClockSource::APBClk,
        frequency: Rate::from_khz(20),
    });
    if configured.is_err() {
        warn!("display: no clock for the backlight");
    }
    let light = backlight.and_then(|pin| {
        let mut channel = pwm.channel(pwm::Number::Channel0, pin);
        let config = pwm::config::Config {
            timer: &clock,
            duty_pct: duty(&screen.settings, false),
            drive_mode: DriveMode::PushPull,
        };
        channel.configure(config).is_ok().then_some(channel)
    });
    let shine = |s: &PanelSettings| {
        if let Some(l) = &light {
            let _ = l.set_duty(duty(s, true));
        }
    };

    let mut rst = rst.map(|r| Output::new(r, Level::High, OutputConfig::default()));
    if let Some(r) = &mut rst {
        Timer::after_millis(5).await;
        r.set_low();
        Timer::after_millis(20).await;
        r.set_high();
    }
    Timer::after_millis(150).await;

    let fail = |e: B::Error| {
        // Once per outage: it is tried again every few seconds.
        defmt::debug!("display bus: {}", e);
        Failed
    };
    let mut painter = Painter::new(panel, &screen.settings).ok_or(Failed)?;
    panel::start(&mut bus, &screen.settings)
        .await
        .map_err(fail)?;
    if !panel.color {
        panel::tune_oled(&mut bus, &screen.settings)
            .await
            .map_err(fail)?;
    }
    if let Some(e) = &mut screen.engine {
        e.redraw();
    }
    let mut ticker = Ticker::every(TICK);
    let mut shown = false;
    loop {
        if let Some(e) = &mut screen.engine {
            e.tick(Instant::now().as_millis(), crate::current().as_ref());
            painter
                .paint(&mut bus, &screen.settings, panel, e)
                .await
                .map_err(fail)?;
        }
        if !shown {
            shown = true;
            panel::show(&mut bus, panel, true).await.map_err(fail)?;
            shine(&screen.settings);
            info!("display: {} running", panel.id);
            screen.enter(DisplayState::Running);
        }
        // Answer everything that waits, then draw it at the next tick.
        while let Either::Second(ask) = select(ticker.next(), ASKS.receive()).await {
            match screen.answer(ask).await {
                Change::None => {}
                Change::Brightness if panel.color => shine(&screen.settings),
                Change::Brightness => panel::tune_oled(&mut bus, &screen.settings)
                    .await
                    .map_err(fail)?,
                Change::Restart => {
                    let _ = panel::show(&mut bus, panel, false).await;
                    return Ok(());
                }
            }
        }
    }
}

/// The backlight's duty in percent.
fn duty(s: &PanelSettings, on: bool) -> u8 {
    let light = if on { s.brightness.min(100) } else { 0 };
    if s.backlight_low { 100 - light } else { light }
}

/// The RAM to draw in.
enum Painter {
    /// Bands of an LCD.
    Color(Vec<u8>),
    /// An OLED's frame, and the one it shows.
    Mono {
        frame: Box<Mono>,
        sent: Option<Box<Mono>>,
    },
}

impl Painter {
    /// `None` if the heap is full.
    fn new(panel: &Panel, s: &PanelSettings) -> Option<Self> {
        if !panel.color {
            return Some(Self::Mono {
                frame: frame(panel, s),
                sent: None,
            });
        }
        let mut buf = Vec::new();
        if buf.try_reserve_exact(BAND_BYTES).is_err() {
            warn!("display: out of memory");
            return None;
        }
        buf.resize(BAND_BYTES, 0);
        Some(Self::Color(buf))
    }

    /// Draws and sends what changed.
    async fn paint<B: Bus>(
        &mut self,
        bus: &mut B,
        s: &PanelSettings,
        panel: &Panel,
        engine: &mut Engine,
    ) -> Result<(), B::Error> {
        match self {
            Self::Color(buf) => {
                while let Some(area) = engine.next_dirty() {
                    let rows = buf.len() as i32 / 2 / area.w.max(1);
                    for band in area.bands(rows) {
                        let Some(mut canvas) = Band::new(band, buf) else {
                            continue;
                        };
                        engine.draw(&mut canvas);
                        panel::window(bus, s, band).await?;
                        bus.data(canvas.bytes()).await?;
                    }
                }
            }
            Self::Mono { frame, sent } => {
                let mut dirty = false;
                while engine.next_dirty().is_some() {
                    dirty = true;
                }
                if dirty {
                    // Pages are compared with the last frame, so drawing all
                    // of it costs little on the wire.
                    engine.draw(frame.as_mut());
                    panel::send_frame(bus, panel, frame, sent.as_deref()).await?;
                    match sent {
                        Some(old) => old.clone_from(frame),
                        None => *sent = Some(frame.clone()),
                    }
                }
            }
        }
        Ok(())
    }
}

#[allow(
    clippy::large_stack_frames,
    reason = "a frame is 2 KiB; built once, on its way to the heap"
)]
#[inline(never)]
fn frame(panel: &Panel, s: &PanelSettings) -> Box<Mono> {
    Box::new(panel.frame(s.rotation))
}

/// The longest command with its data.
const SHORT: usize = 32;

struct SpiBus<'d> {
    spi: SpiDma<'d, Async>,
    dc: Output<'d>,
    cs: Option<Output<'d>>,
}

impl SpiBus<'_> {
    async fn send(&mut self, level: Level, bytes: &[u8]) -> Result<(), spi::Error> {
        self.dc.set_level(level);
        if let Some(cs) = &mut self.cs {
            cs.set_low();
        }
        // Commands are constants in flash, which the DMA can't read.
        let mut ram = [0u8; SHORT];
        let sent = match ram.get_mut(..bytes.len()) {
            Some(short) => {
                short.copy_from_slice(bytes);
                self.spi.write_async(short).await
            }
            None => self.spi.write_async(bytes).await,
        };
        if let Some(cs) = &mut self.cs {
            cs.set_high();
        }
        sent
    }
}

impl Bus for SpiBus<'_> {
    type Error = spi::Error;

    async fn command(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        self.send(Level::Low, bytes).await
    }

    async fn data(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        self.send(Level::High, bytes).await
    }

    async fn wait_ms(&mut self, ms: u32) {
        Timer::after_millis(ms.into()).await;
    }
}

struct I2cBus<'d> {
    i2c: I2c<'d, Async>,
    address: u8,
}

impl I2cBus<'_> {
    /// `kind` tells the display what follows: 0x00 commands, 0x40 pixels.
    async fn send(&mut self, kind: u8, bytes: &[u8]) -> Result<(), i2c::Error> {
        let mut parts = [Operation::Write(&[kind]), Operation::Write(bytes)];
        self.i2c.transaction_async(self.address, &mut parts).await
    }
}

impl Bus for I2cBus<'_> {
    type Error = i2c::Error;

    async fn command(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        self.send(0x00, bytes).await
    }

    async fn data(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        self.send(0x40, bytes).await
    }

    async fn wait_ms(&mut self, ms: u32) {
        Timer::after_millis(ms.into()).await;
    }
}
