extern crate std;

use std::vec;
use std::vec::Vec;

use checked_bytes::garbage::Noise;
use embedded_storage::nor_flash::{
    ErrorType, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};

use super::*;

const SECTOR: usize = 4096;
/// As on the board (`partitions.csv`): the first 6 of 16 sectors.
const RANGE: Range<u32> = 0..6 * SECTOR as u32;
/// The longest record the board has, a display layout.
const LONGEST: usize = 1504;
type Store = super::Store<{ LONGEST + OVERHEAD }>;

/// The board's flash: writes whole words and only clears bits, erases whole
/// sectors. Loses power after `power` more steps, halfway into an erase
/// or a write.
#[derive(Clone)]
struct Flash {
    data: Vec<u8>,
    power: Option<usize>,
    bytes_read: usize,
    erased: Vec<usize>,
}

#[derive(Debug)]
struct NoPower;

impl NorFlashError for NoPower {
    fn kind(&self) -> NorFlashErrorKind {
        NorFlashErrorKind::Other
    }
}

impl Flash {
    fn new() -> Self {
        Self::holding(vec![0xFF; 16 * SECTOR])
    }

    fn holding(data: Vec<u8>) -> Self {
        Self {
            data,
            power: None,
            bytes_read: 0,
            erased: vec![0; 16],
        }
    }

    /// One step: a word written, or a quarter of a sector erased.
    fn step(&mut self) -> Result<(), NoPower> {
        match &mut self.power {
            Some(0) => Err(NoPower),
            Some(n) => {
                *n -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }
}

impl ErrorType for Flash {
    type Error = NoPower;
}

impl ReadNorFlash for Flash {
    const READ_SIZE: usize = 1;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), NoPower> {
        if self.power == Some(0) {
            return Err(NoPower);
        }
        let at = offset as usize;
        bytes.copy_from_slice(&self.data[at..at + bytes.len()]);
        self.bytes_read += bytes.len();
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.data.len()
    }
}

impl NorFlash for Flash {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = SECTOR;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), NoPower> {
        let (from, to) = (from as usize, to as usize);
        assert!(from.is_multiple_of(SECTOR) && to.is_multiple_of(SECTOR));
        for at in (from..to).step_by(SECTOR / 4) {
            self.step()?;
            self.data[at..at + SECTOR / 4].fill(0xFF);
            if at.is_multiple_of(SECTOR) {
                self.erased[at / SECTOR] += 1;
            }
        }
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), NoPower> {
        assert!(offset.is_multiple_of(4) && bytes.len().is_multiple_of(4));
        for (i, word) in bytes.chunks(4).enumerate() {
            let step = self.step();
            let written = if step.is_ok() { word } else { &word[..2] };
            for (to, from) in self.data[offset as usize + i * 4..].iter_mut().zip(written) {
                *to &= from;
            }
            step?;
        }
        Ok(())
    }
}

fn open(flash: &mut Flash) -> Store {
    Store::open(flash, RANGE).unwrap()
}

fn get(store: &mut Store, flash: &mut Flash, g: Group) -> Option<Vec<u8>> {
    store.load(flash, g, |b| Some(b.to_vec()))
}

/// Settings of `g` that differ from save to save.
fn record(g: Group, n: usize) -> Vec<u8> {
    let len = match g {
        Group::Layout => LONGEST,
        Group::Mqtt => 244,
        _ => 5 + 7 * g as usize,
    };
    (0..len).map(|i| (n * 31 + i) as u8).collect()
}

#[test]
fn settings_survive_a_restart() {
    let mut flash = Flash::new();
    let mut store = open(&mut flash);
    for g in Group::ALL {
        assert_eq!(get(&mut store, &mut flash, g), None);
        store.save(&mut flash, g, &record(g, 1)).unwrap();
    }
    let mut store = open(&mut flash);
    for g in Group::ALL {
        assert_eq!(get(&mut store, &mut flash, g), Some(record(g, 1)));
    }
    assert!(store.lost().is_empty());
}

#[test]
fn a_power_cut_leaves_the_old_settings_or_the_new_ones() {
    // From a board that has been in use for a while, so that the saves
    // below run into full sectors and erase old ones.
    let mut flash = Flash::new();
    let mut store = open(&mut flash);
    for n in 0..12 {
        for g in Group::ALL {
            store.save(&mut flash, g, &record(g, n)).unwrap();
        }
    }
    let mut now = [11; Group::ALL.len()];
    let mut cuts = 0;
    let mut erasing = 0;
    for n in 12..20 {
        for g in [Group::Bthome, Group::Layout, Group::Can] {
            let new = record(g, n);
            for power in 0.. {
                let mut cut = flash.clone();
                cut.power = Some(power);
                // The restart, with whatever `open` has to mend.
                let done = Store::open(&mut cut, RANGE)
                    .and_then(|mut store| store.save(&mut cut, g, &new))
                    .is_ok();
                if done {
                    break;
                }
                cuts += 1;
                erasing += usize::from(cut.erased != flash.erased);
                cut.power = None;
                let mut store = open(&mut cut);
                for (other, n) in Group::ALL.into_iter().zip(now) {
                    let is = get(&mut store, &mut cut, other);
                    assert!(
                        is == Some(record(other, n)) || other == g && is.as_ref() == Some(&new),
                        "{other:?} after a cut at step {power} of saving {g:?}"
                    );
                }
                assert!(store.lost().is_empty());
                // And the board can go on saving.
                store.save(&mut cut, g, &new).unwrap();
                assert_eq!(get(&mut store, &mut cut, g), Some(new.clone()));
            }
            open(&mut flash).save(&mut flash, g, &new).unwrap();
            now[g as usize] = n;
        }
    }
    assert!(
        cuts > 2000 && erasing > 0,
        "{cuts} cuts, {erasing} of them after an erase"
    );
}

#[test]
fn a_power_cut_on_the_first_start_is_mended() {
    let mut other = Noise::new(1).bytes(16 * SECTOR);
    other[SECTOR..3 * SECTOR].fill(0xFF);
    for power in 0..80 {
        let mut flash = Flash::holding(other.clone());
        flash.power = Some(power);
        let _ = Store::open(&mut flash, RANGE);
        flash.power = None;
        let mut store = open(&mut flash);
        store.save(&mut flash, Group::Can, b"can").unwrap();
        let mut store = open(&mut flash);
        assert_eq!(get(&mut store, &mut flash, Group::Can).unwrap(), b"can");
        assert!(store.lost().is_empty());
    }
}

/// Flash holds whatever was on the chip before: other firmware's data, or
/// the settings of a BabelBMS that kept them another way.
#[test]
fn other_data_is_erased() {
    let mut noise = Noise::new(7);
    let mut boards = vec![vec![0; 16 * SECTOR], noise.bytes(16 * SECTOR)];
    // One record at the start of each sector, as up to v0.0.20.
    let mut old = vec![0xFF; 16 * SECTOR];
    for sector in old.chunks_mut(SECTOR) {
        let len = 5 + noise.below(200);
        sector[..len].copy_from_slice(&noise.bytes(len));
    }
    boards.push(old);
    // Sectors that look blank from their ends.
    let mut hidden = vec![0xFF; 16 * SECTOR];
    for sector in hidden.chunks_mut(SECTOR) {
        sector[100..200].fill(0);
    }
    boards.push(hidden);
    for data in boards {
        let mut flash = Flash::holding(data.clone());
        let mut store = open(&mut flash);
        for g in Group::ALL {
            assert_eq!(get(&mut store, &mut flash, g), None);
        }
        assert!(store.lost().is_empty());
        // Enough to go round every sector.
        for n in 0..60 {
            store
                .save(&mut flash, Group::Layout, &record(Group::Layout, n))
                .unwrap();
            let layout = get(&mut store, &mut flash, Group::Layout);
            assert_eq!(layout, Some(record(Group::Layout, n)));
        }
        assert_eq!(
            flash.data[6 * SECTOR..],
            data[6 * SECTOR..],
            "outside the range"
        );
    }
}

#[test]
fn lost_settings_are_listed_until_saved_or_dismissed() {
    let mut flash = Flash::new();
    let mut store = open(&mut flash);
    for g in [Group::Can, Group::Alarms, Group::Pins] {
        store.save(&mut flash, g, &record(g, 1)).unwrap();
    }
    // The bytes of two of them go bad.
    for g in [Group::Can, Group::Alarms] {
        let bytes = record(g, 1);
        let at = flash.data.windows(bytes.len()).position(|w| w == bytes);
        flash.data[at.unwrap() + 2] ^= 4;
    }
    let mut store = open(&mut flash);
    let both = Groups::NONE.with(Group::Can).with(Group::Alarms);
    assert_eq!(store.lost(), both);
    assert_eq!(get(&mut store, &mut flash, Group::Can), None);
    assert!(get(&mut store, &mut flash, Group::Pins).is_some());

    store.save(&mut flash, Group::Can, b"new").unwrap();
    assert_eq!(store.lost(), Groups::NONE.with(Group::Alarms));
    // Also after a restart.
    let mut store = open(&mut flash);
    assert_eq!(store.lost(), Groups::NONE.with(Group::Alarms));
    store.dismiss_lost(&mut flash).unwrap();
    assert!(store.lost().is_empty());
    let mut store = open(&mut flash);
    assert_eq!(get(&mut store, &mut flash, Group::Alarms), None);
    assert!(store.lost().is_empty());
}

#[test]
fn settings_the_firmware_cannot_read_are_lost() {
    let mut flash = Flash::new();
    let mut store = open(&mut flash);
    store
        .save(&mut flash, Group::Nut, b"another format")
        .unwrap();
    assert_eq!(store.load(&mut flash, Group::Nut, |_| None::<()>), None);
    assert_eq!(store.lost(), Groups::NONE.with(Group::Nut));
}

#[test]
fn forgotten_settings_are_not_lost() {
    let mut flash = Flash::new();
    let mut store = open(&mut flash);
    store.save(&mut flash, Group::Pairing, b"a BMS").unwrap();
    store.forget(&mut flash, Group::Pairing).unwrap();
    let mut store = open(&mut flash);
    assert_eq!(get(&mut store, &mut flash, Group::Pairing), None);
    assert!(store.lost().is_empty());
}

#[test]
fn a_failed_save_says_so() {
    let mut flash = Flash::new();
    let mut store = open(&mut flash);
    let too_long = [0; LONGEST + 1];
    assert_eq!(
        store.save(&mut flash, Group::Can, &too_long),
        Err(StoreError)
    );
    flash.power = Some(0);
    assert_eq!(store.save(&mut flash, Group::Can, b"can"), Err(StoreError));
}

#[test]
fn saving_the_same_again_writes_nothing() {
    let mut flash = Flash::new();
    let mut store = open(&mut flash);
    store.save(&mut flash, Group::Can, b"can").unwrap();
    let before = flash.data.clone();
    store.save(&mut flash, Group::Can, b"can").unwrap();
    assert_eq!(flash.data, before);
}

/// A save that has to make room reads old sectors through. On the board
/// that holds up every other task, so it must stay short.
#[test]
fn saves_wear_evenly_and_read_little() {
    let mut flash = Flash::new();
    let mut store = open(&mut flash);
    for g in Group::ALL {
        store.save(&mut flash, g, &record(g, 0)).unwrap();
    }
    let mut most = 0;
    for n in 0..20_000 {
        flash.bytes_read = 0;
        store
            .save(&mut flash, Group::Bthome, &record(Group::Bthome, n))
            .unwrap();
        most = most.max(flash.bytes_read);
    }
    let erased = &flash.erased[..6];
    let (least, worst) = (erased.iter().min(), erased.iter().max());
    assert!(worst.unwrap() - least.unwrap() <= 1, "{erased:?}");
    assert!(most < 350_000, "{most} bytes");
}

#[test]
fn damaged_flash_never_panics() {
    let mut flash = Flash::new();
    let mut store = open(&mut flash);
    for n in 0..30 {
        for g in Group::ALL {
            store.save(&mut flash, g, &record(g, n)).unwrap();
        }
    }
    let mut noise = Noise::new(3);
    for _ in 0..1000 {
        let mut damaged = flash.clone();
        for _ in 0..1 + noise.below(200) {
            let at = noise.below(RANGE.end as usize);
            damaged.data[at] = noise.byte();
        }
        let mut store = open(&mut damaged);
        for g in Group::ALL {
            // The CRC keeps damaged settings out: an old save at worst.
            if let Some(bytes) = get(&mut store, &mut damaged, g) {
                assert!((0..30).any(|n| bytes == record(g, n)), "{g:?}");
            }
        }
        let pins = get(&mut store, &mut damaged, Group::Pins);
        // Trying again gets past the damage, and a save that says it worked did.
        let saved = (0..5).any(|_| store.save(&mut damaged, Group::Can, b"new").is_ok());
        assert!(saved);
        // Clearing the damage may cost the other groups, but not silently.
        assert!(
            get(&mut store, &mut damaged, Group::Pins) == pins
                || store.lost().contains(Group::Pins)
        );
        assert_eq!(get(&mut store, &mut damaged, Group::Can).unwrap(), b"new");
    }
}

#[test]
fn group_names_roundtrip() {
    for g in Group::ALL {
        assert_eq!(Group::parse(g.as_str()), Some(g));
    }
    let some = Groups::NONE.with(Group::Can).with(Group::Alarms);
    assert_eq!(std::format!("{some}"), "can,alarms");
    assert_eq!(Groups::parse("can,alarms"), Some(some));
    assert_eq!(Groups::parse(""), Some(Groups::NONE));
    assert_eq!(Groups::parse("can,what"), None);
}
