//! Firmware log lines for the app (`LOG` lines).
//!
//! The firmware keeps its latest log lines in a [`LogRing`]. Each link that
//! asked with `LOG on=1` reads it at its own pace with a cursor: first the
//! lines already kept, then new ones as they come. A link that falls behind
//! by more than the ring holds loses the oldest lines and is told how many.

use core::fmt::{self, Write};

use heapless::{Deque, String};

/// Longest message kept; longer ones are cut and end in `…`.
///
/// Fully percent-encoded (3 bytes a byte) it still fits a [`crate::Line`]
/// with the `LOG` prefix.
pub const MAX_MSG: usize = 160;
pub type Msg = String<MAX_MSG>;

/// How bad a log line is. Debug lines stay on the UART log only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    const ALL: [Self; 3] = [Self::Info, Self::Warn, Self::Error];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// One log line, as in a `LOG` line.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LogLine {
    /// Milliseconds since the board started.
    pub ms: u32,
    pub level: Level,
    pub msg: Msg,
}

/// Formats a message into a [`Msg`], cutting it with `…` when too long.
#[derive(Debug, Default)]
pub struct MsgWriter {
    msg: Msg,
    cut: bool,
}

const ELLIPSIS: char = '…';

impl MsgWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Formats `args` into a message.
    pub fn format(args: fmt::Arguments<'_>) -> Msg {
        let mut w = Self::new();
        // Our `write_str` never fails; a cut is recorded instead.
        let _ = w.write_fmt(args);
        w.finish()
    }

    pub fn finish(mut self) -> Msg {
        if self.cut {
            // Room for it was kept free in `write_str`.
            let _ = self.msg.push(ELLIPSIS);
        }
        self.msg
    }
}

impl Write for MsgWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = MAX_MSG - ELLIPSIS.len_utf8();
        for c in s.chars() {
            // Control characters (a newline in an error text) would break the
            // single-line display; show them as spaces.
            let c = if c.is_control() { ' ' } else { c };
            if self.cut || self.msg.len() + c.len_utf8() > room {
                self.cut = true;
                return Ok(());
            }
            let _ = self.msg.push(c);
        }
        Ok(())
    }
}

/// The latest `N` log lines, numbered in order.
#[derive(Debug)]
pub struct LogRing<const N: usize> {
    lines: Deque<LogLine, N>,
    /// Number of the next line pushed.
    next: u32,
}

/// What a reader gets from [`LogRing::read`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    pub line: LogLine,
    /// Lines the reader missed because the ring had moved past them.
    pub skipped: u32,
    /// The cursor for the next read.
    pub cursor: u32,
}

impl<const N: usize> Default for LogRing<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> LogRing<N> {
    pub const fn new() -> Self {
        Self {
            lines: Deque::new(),
            next: 0,
        }
    }

    pub fn push(&mut self, line: LogLine) {
        if self.lines.is_full() {
            self.lines.pop_front();
        }
        // Can't fail: there is room now (N = 0 holds nothing and drops it).
        let _ = self.lines.push_back(line);
        self.next = self.next.wrapping_add(1);
    }

    /// The cursor that reads every line still kept, oldest first.
    pub fn oldest(&self) -> u32 {
        self.next.wrapping_sub(self.kept())
    }

    /// The cursor that reads only lines pushed from now on.
    pub fn newest(&self) -> u32 {
        self.next
    }

    fn kept(&self) -> u32 {
        u32::try_from(self.lines.len()).unwrap_or(u32::MAX)
    }

    /// The line at `cursor`, or the oldest kept one if that is gone; `None`
    /// when the reader has every line.
    pub fn read(&self, cursor: u32) -> Option<Read> {
        let behind = self.next.wrapping_sub(cursor);
        if behind == 0 {
            return None;
        }
        let kept = self.kept();
        // A cursor ahead of `next` (from before a restart) wraps to a huge
        // `behind`: it reads from the oldest line too.
        let skipped = behind.saturating_sub(kept);
        let behind = behind.min(kept);
        let index = usize::try_from(kept - behind).ok()?;
        let line = self.lines.iter().nth(index)?.clone();
        Some(Read {
            line,
            skipped,
            cursor: self.next.wrapping_sub(behind).wrapping_add(1),
        })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    fn line(n: u32) -> LogLine {
        LogLine {
            ms: n,
            level: Level::Info,
            msg: Msg::try_from("x").unwrap(),
        }
    }

    fn drain<const N: usize>(r: &LogRing<N>, mut cursor: u32) -> (Vec<u32>, u32, u32) {
        let mut got = Vec::new();
        let mut skipped = 0;
        while let Some(read) = r.read(cursor) {
            got.push(read.line.ms);
            skipped += read.skipped;
            cursor = read.cursor;
        }
        (got, skipped, cursor)
    }

    #[test]
    fn reads_in_order_and_follows() {
        let mut r = LogRing::<4>::new();
        assert_eq!(r.read(r.oldest()), None);
        r.push(line(1));
        r.push(line(2));
        let (got, skipped, cursor) = drain(&r, r.oldest());
        assert_eq!((got, skipped), (std::vec![1, 2], 0));
        r.push(line(3));
        let (got, _, _) = drain(&r, cursor);
        assert_eq!(got, [3]);
        assert_eq!(r.read(r.newest()), None);
    }

    #[test]
    fn slow_reader_skips_lost_lines() {
        let mut r = LogRing::<3>::new();
        let start = r.oldest();
        for n in 1..=5 {
            r.push(line(n));
        }
        let (got, skipped, _) = drain(&r, start);
        assert_eq!((got, skipped), (std::vec![3, 4, 5], 2));
        assert_eq!(drain(&r, r.oldest()).0, [3, 4, 5]);
    }

    #[test]
    fn numbering_wraps() {
        let mut r = LogRing::<2> {
            lines: Deque::new(),
            next: u32::MAX - 1,
        };
        let cursor = r.oldest();
        for n in 1..=3 {
            r.push(line(n));
        }
        assert_eq!(r.newest(), 1);
        let (got, skipped, cursor) = drain(&r, cursor);
        assert_eq!((got, skipped), (std::vec![2, 3], 1));
        assert_eq!(cursor, r.newest());
    }

    #[test]
    fn cursor_from_the_future_reads_what_is_kept() {
        let mut r = LogRing::<2>::new();
        r.push(line(1));
        assert_eq!(drain(&r, 1000).0, [1]);
    }

    #[test]
    fn messages_are_cut_and_single_line() {
        let long = "é".repeat(MAX_MSG);
        let m = MsgWriter::format(format_args!("{long}"));
        assert!(m.len() <= MAX_MSG);
        assert!(m.ends_with('…'));
        assert_eq!(
            MsgWriter::format(format_args!("a\nb {}", 7)).as_str(),
            "a b 7"
        );
    }
}
