//! A tiny `const` HID report descriptor builder, so the descriptor reads like
//! the spec instead of a wall of hex.

/// HID short-item prefixes with the size bits cleared.
mod item {
    pub const INPUT: u8 = 0x80;
    pub const FEATURE: u8 = 0xB0;
    pub const COLLECTION: u8 = 0xA0;
    pub const END_COLLECTION: u8 = 0xC0;
    pub const USAGE_PAGE: u8 = 0x04;
    pub const LOGICAL_MIN: u8 = 0x14;
    pub const LOGICAL_MAX: u8 = 0x24;
    pub const UNIT_EXPONENT: u8 = 0x54;
    pub const UNIT: u8 = 0x64;
    pub const REPORT_SIZE: u8 = 0x74;
    pub const REPORT_ID: u8 = 0x84;
    pub const REPORT_COUNT: u8 = 0x94;
    pub const USAGE: u8 = 0x08;
}

pub const COLLECTION_PHYSICAL: u8 = 0x00;
pub const COLLECTION_APPLICATION: u8 = 0x01;
pub const COLLECTION_LOGICAL: u8 = 0x02;

/// Data, Variable, Absolute.
pub const DATA_VAR_ABS: u8 = 0x02;
/// Data, Variable, Absolute, Volatile (feature items the host may poll).
pub const DATA_VAR_ABS_VOLATILE: u8 = 0x82;

const CAP: usize = 512;

#[derive(Debug, Clone, Copy)]
pub struct Builder {
    buf: [u8; CAP],
    len: usize,
}

#[allow(
    clippy::indexing_slicing,
    reason = "runs while compiling (`REPORT_DESCRIPTOR`): an index past the end stops the build"
)]
impl Builder {
    pub const fn new() -> Self {
        Self {
            buf: [0; CAP],
            len: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Copies the first `N` bytes out. `N` must equal [`Self::len`].
    pub const fn finish<const N: usize>(&self) -> [u8; N] {
        assert!(N == self.len, "descriptor length mismatch");
        let mut out = [0; N];
        let mut i = 0;
        while i < N {
            out[i] = self.buf[i];
            i += 1;
        }
        out
    }

    const fn push(mut self, b: u8) -> Self {
        self.buf[self.len] = b;
        self.len += 1;
        self
    }

    const fn raw(mut self, prefix: u8, bytes: [u8; 4], n: usize) -> Self {
        let size_code = match n {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => 3,
        };
        self = self.push(prefix | size_code);
        let mut i = 0;
        while i < n {
            self = self.push(bytes[i]);
            i += 1;
        }
        self
    }

    const fn unsigned(self, prefix: u8, v: u32) -> Self {
        let n = if v <= 0xFF {
            1
        } else if v <= 0xFFFF {
            2
        } else {
            4
        };
        self.raw(prefix, v.to_le_bytes(), n)
    }

    const fn signed(self, prefix: u8, v: i32) -> Self {
        let n = if v >= i8::MIN as i32 && v <= i8::MAX as i32 {
            1
        } else if v >= i16::MIN as i32 && v <= i16::MAX as i32 {
            2
        } else {
            4
        };
        self.raw(prefix, v.to_le_bytes(), n)
    }

    pub const fn usage_page(self, page: u16) -> Self {
        self.unsigned(item::USAGE_PAGE, page as u32)
    }

    /// Usage on the current usage page.
    pub const fn usage(self, id: u16) -> Self {
        self.unsigned(item::USAGE, id as u32)
    }

    /// Extended usage (`page << 16 | id`), independent of the current page.
    pub const fn usage_ext(self, page: u16, id: u16) -> Self {
        self.raw(
            item::USAGE,
            ((page as u32) << 16 | id as u32).to_le_bytes(),
            4,
        )
    }

    pub const fn collection(self, kind: u8) -> Self {
        self.unsigned(item::COLLECTION, kind as u32)
    }

    pub const fn end_collection(self) -> Self {
        self.raw(item::END_COLLECTION, [0; 4], 0)
    }

    pub const fn report_id(self, id: u8) -> Self {
        self.unsigned(item::REPORT_ID, id as u32)
    }

    pub const fn report_size(self, bits: u8) -> Self {
        self.unsigned(item::REPORT_SIZE, bits as u32)
    }

    pub const fn report_count(self, n: u8) -> Self {
        self.unsigned(item::REPORT_COUNT, n as u32)
    }

    pub const fn logical(self, min: i32, max: i32) -> Self {
        self.signed(item::LOGICAL_MIN, min)
            .signed(item::LOGICAL_MAX, max)
    }

    /// Unit and unit exponent (both global items).
    pub const fn unit(self, unit: u32, exponent: i8) -> Self {
        let s = if unit == 0 {
            self.raw(item::UNIT, [0; 4], 1)
        } else {
            self.unsigned(item::UNIT, unit)
        };
        s.raw(item::UNIT_EXPONENT, [(exponent as u8) & 0x0F, 0, 0, 0], 1)
    }

    pub const fn input(self, flags: u8) -> Self {
        self.unsigned(item::INPUT, flags as u32)
    }

    pub const fn feature(self, flags: u8) -> Self {
        self.unsigned(item::FEATURE, flags as u32)
    }
}

impl Default for Builder {
    fn default() -> Self {
        Self::new()
    }
}

/// HID unit codes (HID 1.11, section 6.2.2.7), SI linear system.
pub mod unit {
    pub const NONE: u32 = 0;
    pub const SECOND: u32 = 0x0000_1001;
    /// Volt = g·cm²·s⁻³·A⁻¹ (×10⁷).
    pub const VOLT: u32 = 0x00F0_D121;
    pub const AMPERE: u32 = 0x0010_0001;
    pub const KELVIN: u32 = 0x0001_0001;
}
