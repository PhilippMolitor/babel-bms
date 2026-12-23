//! Firmware updates over WiFi: what to do with each sector of an upload.
//!
//! The upload is the same merged image the USB install writes at offset 0
//! (`cargo xtask image`): bootloader, partition table, the app at the first
//! app slot's offset, the web app bundle at the `web` partition's offset. Over
//! WiFi the board can't rewrite itself from offset 0, so it
//!
//! - refuses the image unless its partition table equals the board's own
//!   (a changed layout needs a USB install, `AGENTS.md` rule 9),
//! - writes the app into the slot it is *not* running from, and only as many
//!   sectors as the app image is long,
//! - writes the web bundle into the `web` partition, if the image has one,
//! - never writes the bootloader, the partition table or the settings.
//!
//! The board feeds the upload one [`SECTOR`] at a time, at its offset in the
//! image ([`Updater::sector`]), does the flash work each answer asks for, and
//! switches to the new slot only if [`Updater::finish`] says the app image
//! was complete and its checksum matched.

use crate::SECTOR;
use crate::bundle;
use crate::crc32::Crc32;

/// Where the partition table sits in a merged image (and in flash).
pub const TABLE_OFFSET: u32 = 0x8000;
/// The partition table's size (ESP-IDF `PARTITION_TABLE_MAX_LEN`).
pub const TABLE_LEN: usize = 0xC00;
/// The app image's first byte.
pub const IMAGE_MAGIC: u8 = 0xE9;
/// `chip_id` in an app image's extended header, for the ESP32-S3.
pub const CHIP_ID_ESP32S3: u16 = 9;
/// `chip_id` for the ESP32-C3.
pub const CHIP_ID_ESP32C3: u16 = 5;
/// Seed of the app image's XOR checksum.
const CHECKSUM_SEED: u8 = 0xEF;
const IMAGE_HEADER_LEN: usize = 24;
const SEGMENT_HEADER_LEN: usize = 8;
const MAX_SEGMENTS: u8 = 16;

/// The board's flash layout, from its own partition table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Layout {
    /// CRC-32 of the board's partition table ([`TABLE_LEN`] bytes).
    pub table_crc: u32,
    /// Offset of the first app slot: where the app sits in a merged image.
    pub app_offset: u32,
    /// Size of one app slot.
    pub app_len: u32,
    pub web_offset: u32,
    pub web_len: u32,
    /// The board's chip ([`CHIP_ID_ESP32S3`], [`CHIP_ID_ESP32C3`]). Every
    /// board shares one partition table, so this is what keeps an image for
    /// another chip off the board.
    pub chip_id: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// Doesn't start like an ESP32 image (no bootloader at offset 0).
    NotAnImage,
    /// The image's partition table differs from the board's.
    LayoutChanged,
    /// The app is built for another chip than the board's.
    WrongChip,
    /// The app image header or segments make no sense.
    BadApp,
    /// The app is larger than an app slot.
    AppTooLarge,
    /// The web bundle is larger than its partition.
    WebTooLarge,
    /// Sectors came out of order or not on a sector boundary.
    OutOfOrder,
    /// The upload ended before the app (or the web bundle) did.
    Truncated,
    /// The app image's checksum doesn't match.
    Checksum,
    /// The web bundle's CRC doesn't match.
    WebChecksum,
}

impl Error {
    pub fn as_str(self) -> &'static str {
        match self {
            Error::NotAnImage => "not a BabelBMS firmware image",
            Error::LayoutChanged => "this image changes the flash layout: install it over USB",
            Error::WrongChip => "this image is for another chip: pick the build for this board",
            Error::BadApp => "the app in this image is damaged",
            Error::AppTooLarge => "the app is larger than its flash slot",
            Error::WebTooLarge => "the web app is larger than its flash partition",
            Error::OutOfOrder => "upload out of order",
            Error::Truncated => "the upload ended early",
            Error::Checksum => "the app's checksum doesn't match: the file is damaged",
            Error::WebChecksum => "the web app's checksum doesn't match: the file is damaged",
        }
    }
}

/// What to do with one sector of the upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Action {
    /// Nothing to write.
    Skip,
    /// Erase and write the sector at this offset in the new app slot.
    App(u32),
    /// Erase and write the sector at this offset in the `web` partition.
    Web(u32),
}

/// What an upload brought, from [`Updater::finish`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Summary {
    pub app_len: u32,
    /// Length of the web bundle written, or `None` if the image had none
    /// (the board keeps the one it has).
    pub web_len: Option<u32>,
}

/// Walks an ESP app image as its bytes go by: finds its length and checks
/// its XOR checksum.
#[derive(Debug, Clone, Copy)]
struct AppParser {
    /// Bytes of the image seen so far.
    pos: u32,
    header: [u8; IMAGE_HEADER_LEN],
    seg_header: [u8; SEGMENT_HEADER_LEN],
    seg_header_have: usize,
    segments_left: u8,
    /// Data bytes left in the current segment.
    seg_left: u32,
    checksum: u8,
    state: AppState,
    /// Total image length, once known.
    len: Option<u32>,
    max_len: u32,
    chip_id: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppState {
    Header,
    SegmentHeader,
    SegmentData,
    /// Padding up to the checksum byte, which ends a 16-byte block.
    Padding,
    Checksum,
    /// SHA-256 after the checksum (`hash_appended`).
    Hash(u8),
    Done,
}

impl AppParser {
    fn new(max_len: u32, chip_id: u16) -> Self {
        Self {
            pos: 0,
            header: [0; IMAGE_HEADER_LEN],
            seg_header: [0; SEGMENT_HEADER_LEN],
            seg_header_have: 0,
            segments_left: 0,
            seg_left: 0,
            checksum: CHECKSUM_SEED,
            state: AppState::Header,
            len: None,
            max_len,
            chip_id,
        }
    }

    fn hash_appended(&self) -> bool {
        self.header.get(23) == Some(&1)
    }

    fn done(&self) -> bool {
        self.state == AppState::Done
    }

    /// Feeds image bytes in order. Bytes after the image's end are ignored.
    fn feed(&mut self, data: &[u8]) -> Result<(), Error> {
        for &b in data {
            if self.state == AppState::Done {
                return Ok(());
            }
            self.byte(b)?;
            self.pos = self.pos.saturating_add(1);
            if self.pos > self.max_len {
                return Err(Error::AppTooLarge);
            }
        }
        Ok(())
    }

    fn byte(&mut self, b: u8) -> Result<(), Error> {
        match self.state {
            AppState::Header => {
                let i = self.pos as usize;
                *self.header.get_mut(i).ok_or(Error::BadApp)? = b;
                if i + 1 == IMAGE_HEADER_LEN {
                    let h = &self.header;
                    if h[0] != IMAGE_MAGIC {
                        return Err(Error::BadApp);
                    }
                    if u16::from_le_bytes([h[12], h[13]]) != self.chip_id {
                        return Err(Error::WrongChip);
                    }
                    self.segments_left = h[1];
                    if self.segments_left == 0 || self.segments_left > MAX_SEGMENTS {
                        return Err(Error::BadApp);
                    }
                    self.state = AppState::SegmentHeader;
                }
            }
            AppState::SegmentHeader => {
                *self
                    .seg_header
                    .get_mut(self.seg_header_have)
                    .ok_or(Error::BadApp)? = b;
                self.seg_header_have += 1;
                if self.seg_header_have == SEGMENT_HEADER_LEN {
                    self.seg_header_have = 0;
                    let s = &self.seg_header;
                    self.seg_left = u32::from_le_bytes([s[4], s[5], s[6], s[7]]);
                    if self.seg_left > self.max_len {
                        return Err(Error::AppTooLarge);
                    }
                    self.segments_left -= 1;
                    self.state = if self.seg_left > 0 {
                        AppState::SegmentData
                    } else {
                        self.after_segment()
                    };
                }
            }
            AppState::SegmentData => {
                self.checksum ^= b;
                self.seg_left -= 1;
                if self.seg_left == 0 {
                    self.state = self.after_segment();
                }
            }
            AppState::Padding => {
                if self.pos % 16 == 15 {
                    self.state = AppState::Checksum;
                    return self.byte(b);
                }
            }
            AppState::Checksum => {
                if b != self.checksum {
                    return Err(Error::Checksum);
                }
                self.state = if self.hash_appended() {
                    AppState::Hash(32)
                } else {
                    self.finish_at(self.pos + 1)
                };
            }
            AppState::Hash(left) => {
                self.state = if left > 1 {
                    AppState::Hash(left - 1)
                } else {
                    self.finish_at(self.pos + 1)
                };
            }
            AppState::Done => {}
        }
        Ok(())
    }

    fn after_segment(&self) -> AppState {
        if self.segments_left > 0 {
            AppState::SegmentHeader
        } else if (self.pos + 1) % 16 == 15 {
            // The next byte is already the checksum's place.
            AppState::Checksum
        } else {
            AppState::Padding
        }
    }

    fn finish_at(&mut self, len: u32) -> AppState {
        self.len = Some(len);
        AppState::Done
    }
}

/// Decides, sector by sector, what an uploaded merged image writes.
#[derive(Debug, Clone)]
pub struct Updater {
    layout: Layout,
    /// Offset of the next sector expected.
    next: u32,
    table: Crc32,
    app: AppParser,
    /// The web bundle's checker, once its header was seen; `None` before,
    /// and for an image without a bundle.
    web: Option<bundle::Checker>,
    web_len: Option<u32>,
    /// The image's partition table matched the board's.
    table_ok: bool,
}

impl Updater {
    pub fn new(layout: Layout) -> Self {
        Self {
            layout,
            next: 0,
            table: Crc32::new(),
            app: AppParser::new(layout.app_len, layout.chip_id),
            web: None,
            web_len: None,
            table_ok: false,
        }
    }

    /// The sector at `offset` in the image: what to write, or why to stop.
    /// The last sector of an upload is padded with `0xFF` to a full one.
    pub fn sector(&mut self, offset: u32, data: &[u8; SECTOR]) -> Result<Action, Error> {
        if offset != self.next {
            return Err(Error::OutOfOrder);
        }
        self.next = offset.saturating_add(SECTOR as u32);
        let l = self.layout;
        let in_region =
            |start: u32, len: u32| offset >= start && offset < start.saturating_add(len);

        if offset == 0 && data[0] != IMAGE_MAGIC {
            return Err(Error::NotAnImage);
        }
        if in_region(TABLE_OFFSET, TABLE_LEN as u32) {
            let from = (TABLE_OFFSET - offset) as usize;
            let to = (from + TABLE_LEN).min(SECTOR);
            self.table.update(data.get(from..to).unwrap_or_default());
            if self.table.finish() != l.table_crc {
                return Err(Error::LayoutChanged);
            }
            self.table_ok = true;
            return Ok(Action::Skip);
        }
        if in_region(l.app_offset, l.app_len) {
            if !self.table_ok {
                // The app came before the table: not our layout.
                return Err(Error::LayoutChanged);
            }
            if self.app.done() {
                return Ok(Action::Skip);
            }
            self.app.feed(data)?;
            return Ok(Action::App(offset - l.app_offset));
        }
        if in_region(l.web_offset, l.web_len) {
            let at = offset - l.web_offset;
            if at == 0 {
                // An image without a bundle keeps the board's.
                if let Some(h) = bundle::Header::parse(data) {
                    if h.len > l.web_len {
                        return Err(Error::WebTooLarge);
                    }
                    let mut c = h.checker();
                    c.update(data.get(bundle::HEADER_LEN..).unwrap_or_default());
                    self.web = Some(c);
                    self.web_len = Some(h.len);
                }
            } else if let Some(c) = &mut self.web {
                if c.remaining() == 0 {
                    return Ok(Action::Skip);
                }
                c.update(data);
            }
            return Ok(match self.web_len {
                Some(len) if at < len => Action::Web(at),
                _ => Action::Skip,
            });
        }
        Ok(Action::Skip)
    }

    /// Ends the upload. `Ok` means the new slot holds a complete app with a
    /// matching checksum (and the bundle, if any, matched too).
    pub fn finish(&self) -> Result<Summary, Error> {
        if !self.table_ok {
            return Err(Error::Truncated);
        }
        let app_len = match self.app.len {
            Some(n) => n,
            // The whole slot went by and the image still hadn't ended.
            None if self.app.pos >= self.layout.app_len => return Err(Error::AppTooLarge),
            None => return Err(Error::Truncated),
        };
        let web_len = match &self.web {
            Some(c) if c.remaining() > 0 => return Err(Error::Truncated),
            Some(c) if !c.ok() => return Err(Error::WebChecksum),
            Some(_) => self.web_len,
            None => None,
        };
        Ok(Summary { app_len, web_len })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: u32 = 0x10000;
    const SLOT: u32 = 0x20000;
    const WEB: u32 = APP + 2 * SLOT;
    const WEB_LEN: u32 = 0x4000;

    fn table() -> Vec<u8> {
        let mut t = vec![0xFF; TABLE_LEN];
        t[..4].copy_from_slice(&[0xAA, 0x50, 1, 2]);
        t
    }

    fn layout() -> Layout {
        Layout {
            table_crc: Crc32::of(&table()),
            app_offset: APP,
            app_len: SLOT,
            web_offset: WEB,
            web_len: WEB_LEN,
            chip_id: CHIP_ID_ESP32S3,
        }
    }

    /// An ESP32-S3 app image with these segments.
    fn app(segments: &[&[u8]], hash: bool) -> Vec<u8> {
        let mut a = vec![0u8; IMAGE_HEADER_LEN];
        a[0] = IMAGE_MAGIC;
        a[1] = segments.len() as u8;
        a[12..14].copy_from_slice(&CHIP_ID_ESP32S3.to_le_bytes());
        a[23] = hash as u8;
        let mut sum = CHECKSUM_SEED;
        for s in segments {
            a.extend_from_slice(&0x4200_0000u32.to_le_bytes());
            a.extend_from_slice(&(s.len() as u32).to_le_bytes());
            a.extend_from_slice(s);
            sum = s.iter().fold(sum, |c, b| c ^ b);
        }
        while a.len() % 16 != 15 {
            a.push(0);
        }
        a.push(sum);
        if hash {
            a.extend_from_slice(&[0x5A; 32]);
        }
        a
    }

    fn web() -> Vec<u8> {
        bundle::pack(&[bundle::File {
            path: "index.html".into(),
            data: vec![b'x'; 5000],
            gzip: false,
        }])
        .unwrap()
    }

    /// A merged image as `cargo xtask image` builds it.
    fn merged(app: &[u8], web: Option<&[u8]>) -> Vec<u8> {
        let mut m = vec![0xFF; APP as usize];
        m[0] = IMAGE_MAGIC;
        m[TABLE_OFFSET as usize..TABLE_OFFSET as usize + TABLE_LEN].copy_from_slice(&table());
        m.extend_from_slice(app);
        if let Some(w) = web {
            m.resize(WEB as usize, 0xFF);
            m.extend_from_slice(w);
        }
        m
    }

    /// Feeds `image` like the board does; returns the actions and the result.
    fn run(image: &[u8]) -> (Vec<Action>, Result<Summary, Error>) {
        run_on(layout(), image)
    }

    /// [`run`] on a board with this layout.
    fn run_on(layout: Layout, image: &[u8]) -> (Vec<Action>, Result<Summary, Error>) {
        let mut u = Updater::new(layout);
        let mut actions = Vec::new();
        for (i, chunk) in image.chunks(SECTOR).enumerate() {
            let mut s = [0xFF; SECTOR];
            s[..chunk.len()].copy_from_slice(chunk);
            match u.sector((i * SECTOR) as u32, &s) {
                Ok(a) => actions.push(a),
                Err(e) => return (actions, Err(e)),
            }
        }
        (actions, u.finish())
    }

    fn writes(actions: &[Action]) -> (Vec<u32>, Vec<u32>) {
        let app = actions
            .iter()
            .filter_map(|a| match a {
                Action::App(o) => Some(*o),
                _ => None,
            })
            .collect();
        let web = actions
            .iter()
            .filter_map(|a| match a {
                Action::Web(o) => Some(*o),
                _ => None,
            })
            .collect();
        (app, web)
    }

    #[test]
    fn writes_only_the_app_and_the_bundle() {
        let a = app(&[&[1; 5000], &[2; 3000]], true);
        let w = web();
        let (actions, r) = run(&merged(&a, Some(&w)));
        let s = r.unwrap();
        assert_eq!(s.app_len as usize, a.len());
        assert_eq!(s.web_len, Some(w.len() as u32));
        let (app_w, web_w) = writes(&actions);
        // 8080 bytes of app: two sectors, nothing after the image's end.
        assert_eq!(a.len(), 8080);
        assert_eq!(app_w, vec![0, 0x1000]);
        assert_eq!(web_w, vec![0, 0x1000]);
    }

    #[test]
    fn an_image_without_a_bundle_keeps_the_boards() {
        let a = app(&[&[1; 100]], false);
        let (actions, r) = run(&merged(&a, None));
        assert_eq!(r.unwrap().web_len, None);
        assert_eq!(writes(&actions).1, Vec::<u32>::new());
        // Erased flash where the bundle would be counts the same.
        let (_, r) = run(&merged(&a, Some(&[0xFF; 64])));
        assert_eq!(r.unwrap().web_len, None);
    }

    #[test]
    fn checksum_byte_right_after_the_segments() {
        // Header 24 + segment header 8 + 15 data bytes = 47: 47 % 16 == 15.
        let a = app(&[&[7; 15]], false);
        assert_eq!(a.len(), 48);
        assert_eq!(run(&merged(&a, None)).1.unwrap().app_len, 48);
    }

    #[test]
    fn refuses_a_damaged_app() {
        let mut a = app(&[&[1; 100]], false);
        a[40] ^= 0xFF;
        assert_eq!(run(&merged(&a, None)).1, Err(Error::Checksum));
    }

    #[test]
    fn refuses_a_damaged_bundle() {
        let a = app(&[&[1; 100]], false);
        let mut w = web();
        let last = w.len() - 1;
        w[last] ^= 1;
        assert_eq!(run(&merged(&a, Some(&w))).1, Err(Error::WebChecksum));
    }

    #[test]
    fn refuses_another_layout() {
        let a = app(&[&[1; 100]], false);
        let mut m = merged(&a, None);
        m[TABLE_OFFSET as usize + 40] ^= 1;
        assert_eq!(run(&m).1, Err(Error::LayoutChanged));
    }

    #[test]
    fn refuses_another_chip() {
        let mut a = app(&[&[1; 100]], false);
        a[12] = 5; // ESP32-C3
        assert_eq!(run(&merged(&a, None)).1, Err(Error::WrongChip));
    }

    #[test]
    fn an_esp32c3_takes_only_its_own_images() {
        let c3 = Layout {
            chip_id: CHIP_ID_ESP32C3,
            ..layout()
        };
        let s3_app = app(&[&[1; 100]], false);
        assert_eq!(run_on(c3, &merged(&s3_app, None)).1, Err(Error::WrongChip));
        let mut c3_app = s3_app.clone();
        c3_app[12..14].copy_from_slice(&CHIP_ID_ESP32C3.to_le_bytes());
        assert_eq!(
            run_on(c3, &merged(&c3_app, None)).1.map(|s| s.app_len),
            Ok(c3_app.len() as u32)
        );
    }

    #[test]
    fn refuses_something_else() {
        assert_eq!(run(&[0u8; 100]).1, Err(Error::NotAnImage));
        let mut m = merged(&app(&[&[1; 10]], false), None);
        m[APP as usize] = 0;
        assert_eq!(run(&m).1, Err(Error::BadApp));
    }

    #[test]
    fn refuses_a_truncated_upload() {
        let a = app(&[&[1; 9000]], false);
        let m = merged(&a, None);
        assert_eq!(run(&m[..APP as usize + 4096]).1, Err(Error::Truncated));
        assert_eq!(run(&m[..0x9000]).1, Err(Error::Truncated));
        assert_eq!(run(&m[..100]).1, Err(Error::Truncated));
        let w = web();
        let m = merged(&a, Some(&w));
        assert_eq!(run(&m[..WEB as usize + 4096]).1, Err(Error::Truncated));
    }

    #[test]
    fn refuses_an_app_larger_than_its_slot() {
        let a = app(&[&vec![1; SLOT as usize]], false);
        assert_eq!(run(&merged(&a, None)).1, Err(Error::AppTooLarge));
        // A segment that claims to be huge fails before any data arrives.
        let mut a = app(&[&[1; 10]], false);
        a[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(run(&merged(&a, None)).1, Err(Error::AppTooLarge));
    }

    #[test]
    fn refuses_a_bundle_larger_than_its_partition() {
        let a = app(&[&[1; 10]], false);
        let mut w = web();
        w[8..12].copy_from_slice(&(WEB_LEN + 1).to_le_bytes());
        assert_eq!(run(&merged(&a, Some(&w))).1, Err(Error::WebTooLarge));
    }

    #[test]
    fn refuses_sectors_out_of_order() {
        let mut u = Updater::new(layout());
        let mut s = [0xFF; SECTOR];
        s[0] = IMAGE_MAGIC;
        assert_eq!(u.sector(0, &s), Ok(Action::Skip));
        assert_eq!(u.sector(0x2000, &s), Err(Error::OutOfOrder));
    }

    #[test]
    fn never_touches_anything_past_the_web_partition() {
        let a = app(&[&[1; 10]], false);
        let mut m = merged(&a, Some(&web()));
        m.resize((WEB + WEB_LEN) as usize + 3 * SECTOR, 0x11);
        let (actions, r) = run(&m);
        assert!(r.is_ok());
        assert!(actions.iter().rev().take(3).all(|a| *a == Action::Skip));
    }

    #[test]
    fn garbage_never_panics() {
        // The image header and the first segment's header decide what
        // everything after them means.
        let good = app(&[&[1; 40], &[2; 9]], true);
        let image = merged(&good, None);
        let head = &good[..IMAGE_HEADER_LEN + 16];
        checked_bytes::garbage::feed(&[head], |input| {
            // Written over the start of the app, of the partition table and
            // of the whole image.
            for at in [APP as usize, TABLE_OFFSET as usize, 0] {
                let mut damaged = image.clone();
                for (to, &from) in damaged[at..].iter_mut().zip(input) {
                    *to = from;
                }
                let _ = run(&damaged);
            }
        });
    }
}
