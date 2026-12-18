//! Splitting the byte stream from the port into lines.

use heapless::Vec;

use crate::{Error, MAX_LINE};

/// Splits a byte stream into lines. Overlong lines are dropped whole.
#[derive(Debug, Default)]
pub struct LineReader {
    buf: Vec<u8, MAX_LINE>,
    overflow: bool,
}

impl LineReader {
    pub const fn new() -> Self {
        Self {
            buf: Vec::new(),
            overflow: false,
        }
    }

    /// Feeds bytes; calls `f` with each complete line (without `\r\n`), or
    /// with `Err` for a line that was too long.
    pub fn push(&mut self, data: &[u8], mut f: impl FnMut(Result<&str, Error>)) {
        for &b in data {
            match b {
                b'\n' | b'\r' => {
                    if self.overflow {
                        f(Err(Error::TooLong));
                    } else if !self.buf.is_empty() {
                        match core::str::from_utf8(&self.buf) {
                            Ok(s) => f(Ok(s)),
                            Err(_) => f(Err(Error::BadArgument)),
                        }
                    }
                    self.buf.clear();
                    self.overflow = false;
                }
                _ if self.overflow => {}
                _ => {
                    if self.buf.push(b).is_err() {
                        self.overflow = true;
                    }
                }
            }
        }
    }
}
