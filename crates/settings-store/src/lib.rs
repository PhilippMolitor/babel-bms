//! The board's settings in flash.
//!
//! Each [`Group`] of settings is one record, in the bytes its own crate
//! makes and checks. `sequential-storage` keeps them: a save appends the new
//! record and leaves the old one until the sector is needed again, so a
//! power cut leaves either the old settings or the new ones. It checks every
//! record with a CRC and uses the sectors in turn.
//!
//! [`Store`] adds what tells lost settings from ones never made. It notes
//! which groups were ever saved: one of those that is missing, or that its
//! crate refuses, is in [`Store::lost`] until it is saved again or
//! [dismissed](Store::dismiss_lost).
//!
//! The flash is lent to each call, as the firmware also needs it for the
//! on-board web app and updates. It is blocking: nothing here waits.
#![no_std]

mod flash;
mod group;
#[cfg(test)]
mod tests;

use core::ops::Range;

use embassy_futures::block_on;
use embedded_storage::nor_flash::NorFlash;
use sequential_storage::Error;
use sequential_storage::cache::key_pointers::ArrayKeyPointers;
use sequential_storage::cache::page_states::ArrayPageStates;
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::map::{MapConfig, MapStorage};

use flash::Blocking;
pub use group::{Group, Groups};

/// The key of the note of which groups were ever saved.
const KNOWN: u8 = 0xFF;

const KEYS: usize = Group::ALL.len() + 1;
/// Sectors a store can have.
const SECTORS: usize = 16;

const TRIES: usize = 3;

/// Bytes a record takes in the buffer on top of its own: its key, and the
/// rounding up to whole words.
pub const OVERHEAD: usize = 4;

/// The flash failed, or a record is longer than the buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct StoreError;

/// The settings, with room for records of up to `N` - [`OVERHEAD`] bytes.
#[derive(Debug)]
pub struct Store<const N: usize> {
    /// The part of the flash that is the store's: at least two sectors.
    range: Range<u32>,
    buf: [u8; N],
    known: Groups,
    lost: Groups,
}

impl<const N: usize> Store<N> {
    /// Opens the settings in `range` of `flash`. Whatever else is in there
    /// is erased.
    pub fn open(flash: &mut impl NorFlash, range: Range<u32>) -> Result<Self, StoreError> {
        let mut store = Self {
            range,
            buf: [0; N],
            known: Groups::NONE,
            lost: Groups::NONE,
        };
        let known = match store.fetch(flash, KNOWN) {
            Ok(Some(&[a, b])) => Some(Groups(u16::from_le_bytes([a, b]))),
            _ => None,
        };
        let mut found = Groups::NONE;
        for g in Group::ALL {
            if matches!(store.fetch(flash, g as u8), Ok(Some(_))) {
                found = found.with(g);
            }
        }
        if known.is_none() && found.is_empty() {
            store.format(flash)?;
        }
        store.known = Groups(known.unwrap_or_default().0 | found.0);
        store.lost = Groups(store.known.0 & !found.0);
        Ok(store)
    }

    /// The saved settings of `g`, if there are any that `parse` takes.
    pub fn load<T>(
        &mut self,
        flash: &mut impl NorFlash,
        g: Group,
        parse: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Option<T> {
        let known = self.known.contains(g);
        let parsed = match self.fetch(flash, g as u8) {
            // Forgotten on purpose, or never saved.
            Ok(Some([])) => return None,
            Ok(None) if !known => return None,
            Ok(Some(bytes)) => parse(bytes),
            Ok(None) | Err(StoreError) => None,
        };
        if parsed.is_none() {
            self.lost = self.lost.with(g);
        }
        parsed
    }

    /// Saves the settings of `g`. Writes nothing if they are saved already.
    pub fn save(
        &mut self,
        flash: &mut impl NorFlash,
        g: Group,
        bytes: &[u8],
    ) -> Result<(), StoreError> {
        if self.fetch(flash, g as u8) != Ok(Some(bytes)) {
            self.put(flash, g as u8, bytes)?;
        }
        self.lost = self.lost.without(g);
        if !self.known.contains(g) {
            // The settings are safe already: without this note only their
            // loss would go unnoticed, until `open` makes up for it.
            let known = self.known.with(g);
            if self.put(flash, KNOWN, &known.0.to_le_bytes()).is_ok() {
                self.known = known;
            }
        }
        Ok(())
    }

    /// Drops the settings of `g`.
    pub fn forget(&mut self, flash: &mut impl NorFlash, g: Group) -> Result<(), StoreError> {
        if !self.known.contains(g) {
            return Ok(());
        }
        // Empty: gone on purpose.
        self.save(flash, g, &[])
    }

    /// The groups that were saved once and can't be read any more. One
    /// saved by other firmware shows up only after [`Store::load`].
    pub fn lost(&self) -> Groups {
        self.lost
    }

    /// Stops listing the lost groups: they are as if never set.
    pub fn dismiss_lost(&mut self, flash: &mut impl NorFlash) -> Result<(), StoreError> {
        self.lost.iter().try_for_each(|g| self.forget(flash, g))
    }

    /// Erases every sector that isn't blank. The groups in `known` are
    /// lost then.
    fn format(&mut self, flash: &mut impl NorFlash) -> Result<(), StoreError> {
        for sector in self.range.clone().step_by(sector_len(flash)) {
            let end = sector + sector_len(flash) as u32;
            if !is_blank(flash, sector..end)? {
                flash.erase(sector, end).map_err(|_| StoreError)?;
            }
        }
        self.lost = self.known;
        self.write(flash, KNOWN, &self.known.0.to_le_bytes())
            .map_err(|_| StoreError)
    }

    fn fetch(&mut self, flash: &mut impl NorFlash, key: u8) -> Result<Option<&[u8]>, StoreError> {
        let mut map = map(flash, &self.range)?;
        block_on(map.fetch_item(&mut self.buf, &key)).map_err(|_| StoreError)
    }

    /// Writes a record and reads it back: a damaged spot takes a write
    /// without an error. The next try lands behind it.
    fn put(&mut self, flash: &mut impl NorFlash, key: u8, bytes: &[u8]) -> Result<(), StoreError> {
        if bytes.len() + OVERHEAD > N {
            return Err(StoreError);
        }
        for _ in 0..TRIES {
            match self.write(flash, key, bytes) {
                Ok(()) if self.fetch(flash, key) == Ok(Some(bytes)) => return Ok(()),
                Ok(()) => {}
                // Damage the library can't mend: starting over beats never
                // saving again.
                Err(Error::Corrupted { .. }) => self.format(flash)?,
                Err(_) => return Err(StoreError),
            }
        }
        Err(StoreError)
    }

    fn write<F: NorFlash>(
        &mut self,
        flash: &mut F,
        key: u8,
        bytes: &[u8],
    ) -> Result<(), Error<F::Error>> {
        let mut map = map(flash, &self.range).map_err(|StoreError| Error::BufferTooBig)?;
        block_on(map.store_item(&mut self.buf, &key, &bytes))
    }
}

type Map<'a, F> = MapStorage<
    u8,
    Blocking<'a, F>,
    Cache<ArrayPageStates<SECTORS>, Uncached, ArrayKeyPointers<u8, KEYS>, u8>,
>;

fn map<'a, F: NorFlash>(flash: &'a mut F, range: &Range<u32>) -> Result<Map<'a, F>, StoreError> {
    let config = MapConfig::try_new(range.clone()).map_err(|_| StoreError)?;
    let cache = Cache::new(ArrayPageStates::new(), Uncached, ArrayKeyPointers::new());
    Ok(MapStorage::new(Blocking(flash), config, cache))
}

fn sector_len<F: NorFlash>(_: &F) -> usize {
    F::ERASE_SIZE
}

fn is_blank(flash: &mut impl NorFlash, range: Range<u32>) -> Result<bool, StoreError> {
    let mut chunk = [0; 64];
    for at in range.step_by(chunk.len()) {
        flash.read(at, &mut chunk).map_err(|_| StoreError)?;
        if chunk != [0xFF; 64] {
            return Ok(false);
        }
    }
    Ok(true)
}
