//! Counting quick resets: three in a row start the WiFi hotspot.
//!
//! The count lives in a flash sector of its own so any reset keeps it (the
//! RESET button cuts power to the chip's RTC memory). Each boot marks one
//! more byte `0x00`, which flash can do without an erase; a boot that lasts
//! [`QUICK`] erases the sector again. So `n` resets, each within [`QUICK`]
//! of the last boot, leave `n` marks.

/// A boot shorter than this counts towards [`RESETS`].
pub const QUICK_SECS: u64 = 3;
/// Boots in a row (the first plus two quick resets) that start the hotspot.
pub const RESETS: usize = 3;
/// Bytes of the sector the counter reads; more marks than this read as full.
pub const LEN: usize = 16;

/// Quick boots before this one: the `0x00` marks at the start of `record`.
/// Anything else (erased flash, other data) ends the count.
pub fn count(record: &[u8]) -> usize {
    record.iter().take_while(|&&b| b == 0).count()
}

/// Where this boot writes its mark, if there is room.
pub fn mark_at(record: &[u8]) -> Option<usize> {
    let n = count(record);
    (n < record.len() && record.get(n) == Some(&0xFF)).then_some(n)
}

/// Whether this boot (with `before` quick boots before it) starts the hotspot.
pub fn hotspot(before: usize) -> bool {
    before + 1 >= RESETS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn third_quick_boot_starts_the_hotspot() {
        let mut r = [0xFF; LEN];
        for boot in 1..=3 {
            let before = count(&r);
            assert_eq!(hotspot(before), boot == 3, "boot {boot}");
            r[mark_at(&r).unwrap()] = 0;
        }
    }

    #[test]
    fn erased_or_foreign_data_counts_nothing() {
        assert_eq!(count(&[0xFF; LEN]), 0);
        assert_eq!(count(&[0x12, 0, 0]), 0);
        assert_eq!(count(&[0, 0x12, 0]), 1);
    }

    #[test]
    fn no_mark_on_a_full_or_damaged_record() {
        assert_eq!(mark_at(&[0; LEN]), None);
        // The next byte isn't erased: writing would leave garbage.
        assert_eq!(mark_at(&[0, 0x12, 0xFF]), None);
        assert_eq!(mark_at(&[0, 0xFF]), Some(1));
    }
}
