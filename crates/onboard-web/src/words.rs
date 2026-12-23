//! Records of any length, as the whole words flash writes.

/// The flash driver refuses a write whose offset or length isn't a multiple
/// of this.
pub const WORD: usize = 4;

/// Splits a record into what flash can write: its whole words, then the
/// bytes left over in one more word, padded with `0xFF` (erased flash).
/// Write the second right after the first.
pub fn split(record: &[u8]) -> (&[u8], Option<[u8; WORD]>) {
    let (whole, rest) = record.split_at(record.len() / WORD * WORD);
    if rest.is_empty() {
        return (whole, None);
    }
    let mut last = [0xFF; WORD];
    for (to, from) in last.iter_mut().zip(rest) {
        *to = *from;
    }
    (whole, Some(last))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The link record (5 bytes) and the battery record (7) were written as
    /// they are, which the flash driver refuses: neither could be saved.
    #[test]
    fn every_length_is_written_in_whole_words() {
        let record: [u8; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 9];
        for len in 0..=record.len() {
            let record = &record[..len];
            let (whole, last) = split(record);
            assert_eq!(whole.len() % WORD, 0, "{len} bytes");
            let written = [whole, last.as_ref().map_or(&[][..], |w| &w[..])].concat();
            assert_eq!(written.len(), len.next_multiple_of(WORD), "{len} bytes");
            assert_eq!(&written[..len], record);
            assert!(written[len..].iter().all(|&b| b == 0xFF), "{len} bytes");
        }
    }
}
