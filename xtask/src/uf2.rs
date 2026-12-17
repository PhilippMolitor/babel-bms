//! Minimal ELF -> UF2 conversion (https://github.com/microsoft/uf2).

use std::collections::BTreeMap;

use object::Endianness;
use object::elf::{FileHeader32, PT_LOAD, SHF_ALLOC, SHT_PROGBITS};
use object::read::elf::{FileHeader, ProgramHeader, SectionHeader};

pub const BLOCK_SIZE: usize = 512;
const PAYLOAD: usize = 256;
const MAGIC_START0: u32 = 0x0A32_4655;
const MAGIC_START1: u32 = 0x9E5D_5157;
const MAGIC_END: u32 = 0x0AB1_6F30;
const FLAG_FAMILY_ID: u32 = 0x0000_2000;

/// Family ID accepted by the Adafruit nRF52 bootloader.
pub const FAMILY_NRF52840: u32 = 0xADA5_2840;

/// Loadable segments as (load address, bytes), using the physical (LMA)
/// address so initialised `.data` lands in flash. Segments that hold no
/// section (lld can emit one just for the ELF headers) are skipped.
pub fn load_segments(elf: &[u8]) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let header = FileHeader32::<Endianness>::parse(elf).map_err(|e| e.to_string())?;
    let endian = header.endian().map_err(|e| e.to_string())?;
    if endian != Endianness::Little {
        return Err("expected a little-endian ELF".into());
    }
    let sections: Vec<(u32, u32)> = header
        .sections(endian, elf)
        .map_err(|e| e.to_string())?
        .iter()
        .filter(|sh| sh.sh_type(endian) == SHT_PROGBITS && sh.sh_flags(endian) & SHF_ALLOC != 0)
        .map(|sh| (sh.sh_offset(endian), sh.sh_size(endian)))
        .filter(|&(_, size)| size > 0)
        .collect();
    let mut out = Vec::new();
    for ph in header
        .program_headers(endian, elf)
        .map_err(|e| e.to_string())?
    {
        if ph.p_type(endian) != PT_LOAD || ph.p_filesz(endian) == 0 {
            continue;
        }
        let (start, len) = (ph.p_offset(endian), ph.p_filesz(endian));
        if !sections
            .iter()
            .any(|&(off, _)| off >= start && off < start + len)
        {
            continue;
        }
        let data = ph
            .data(endian, elf)
            .map_err(|()| "bad segment".to_string())?;
        out.push((ph.p_paddr(endian), data.to_vec()));
    }
    if out.is_empty() {
        return Err("ELF has no loadable segments".into());
    }
    Ok(out)
}

/// Packs segments into 256-byte UF2 blocks, padding partial pages with 0xFF.
pub fn encode(segments: &[(u32, Vec<u8>)], family: u32) -> Vec<u8> {
    let mut pages: BTreeMap<u32, [u8; PAYLOAD]> = BTreeMap::new();
    for (addr, data) in segments {
        for (i, byte) in data.iter().enumerate() {
            let a = addr + i as u32;
            let page = a & !(PAYLOAD as u32 - 1);
            pages.entry(page).or_insert([0xFF; PAYLOAD])[(a - page) as usize] = *byte;
        }
    }
    let total = pages.len() as u32;
    let mut out = Vec::with_capacity(pages.len() * BLOCK_SIZE);
    for (n, (addr, payload)) in pages.iter().enumerate() {
        let mut block = [0u8; BLOCK_SIZE];
        let words = [
            MAGIC_START0,
            MAGIC_START1,
            FLAG_FAMILY_ID,
            *addr,
            PAYLOAD as u32,
            n as u32,
            total,
            family,
        ];
        for (i, w) in words.iter().enumerate() {
            block[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        block[32..32 + PAYLOAD].copy_from_slice(payload);
        block[BLOCK_SIZE - 4..].copy_from_slice(&MAGIC_END.to_le_bytes());
        out.extend_from_slice(&block);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap())
    }

    #[test]
    fn splits_and_pads_pages() {
        let segs = vec![(0x26000, vec![0xAA; 300]), (0x26200, vec![1, 2, 3])];
        let uf2 = encode(&segs, FAMILY_NRF52840);
        assert_eq!(uf2.len(), 3 * BLOCK_SIZE);
        let blocks: Vec<_> = uf2.chunks(BLOCK_SIZE).collect();
        assert_eq!(
            blocks.iter().map(|b| word(b, 3)).collect::<Vec<_>>(),
            [0x26000, 0x26100, 0x26200]
        );
        for (i, b) in blocks.iter().enumerate() {
            assert_eq!(word(b, 0), MAGIC_START0);
            assert_eq!(word(b, 5), i as u32);
            assert_eq!(word(b, 6), 3);
            assert_eq!(word(b, 7), FAMILY_NRF52840);
            assert_eq!(word(b, 127), MAGIC_END);
        }
        // second page: 44 bytes of data then 0xFF padding
        assert_eq!(blocks[1][32 + 43], 0xAA);
        assert_eq!(blocks[1][32 + 44], 0xFF);
        assert_eq!(&blocks[2][32..36], &[1, 2, 3, 0xFF]);
    }
}
