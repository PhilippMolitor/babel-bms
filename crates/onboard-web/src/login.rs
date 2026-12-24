//! The password for the setup page on the home network: who gave it stays
//! logged in with a cookie.
//!
//! The page travels over plain HTTP, so the password keeps out the people on
//! the network, not somebody who reads its traffic. The hotspot and USB never
//! ask for it: a forgotten one is replaced there.

use core::fmt::Write;

use heapless::String;

pub const MAX_PASS: usize = 32;
pub type PagePass = String<MAX_PASS>;

/// Whether `text` can be the password (empty: none).
pub fn valid_pass(text: &str) -> bool {
    text.len() <= MAX_PASS && !text.chars().any(char::is_control)
}

/// After a wrong password nobody can try another for this long.
const WAIT_MS: u64 = 1000;
const COOKIE: &str = "babelbms";
/// How long a browser keeps the cookie: 30 days.
const COOKIE_SECS: u32 = 30 * 24 * 3600;

type Token = [u8; 16];
/// The value of a `Set-Cookie` header.
pub type SetCookie = String<96>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    LoggedIn(SetCookie),
    Wrong,
    /// Too soon after a wrong one; this one wasn't looked at.
    Wait,
}

/// Who is logged in. All browsers get the same token, made at the first
/// login after a start, so a restart logs everyone out.
#[derive(Debug, Default)]
pub struct Logins {
    token: Option<Token>,
    wait_until: u64,
}

impl Logins {
    pub const fn new() -> Self {
        Self {
            token: None,
            wait_until: 0,
        }
    }

    /// Checks what was typed at `now` (milliseconds since the start).
    /// `random` makes a token nobody can guess.
    pub fn log_in(
        &mut self,
        typed: &[u8],
        pass: &PagePass,
        now: u64,
        random: impl FnOnce() -> Token,
    ) -> Outcome {
        if now < self.wait_until {
            return Outcome::Wait;
        }
        if !same(typed, pass.as_bytes()) {
            self.wait_until = now.saturating_add(WAIT_MS);
            return Outcome::Wrong;
        }
        let token = self.token.get_or_insert_with(random);
        let mut c = SetCookie::new();
        // A test holds the length to this.
        let _ = write!(
            c,
            "{COOKIE}={}; Path=/; Max-Age={COOKIE_SECS}; HttpOnly; SameSite=Lax",
            hex(token)
        );
        Outcome::LoggedIn(c)
    }

    /// Whether a request with this `Cookie` header is from a browser that is
    /// logged in.
    pub fn knows(&self, cookies: &str) -> bool {
        self.token.as_ref().is_some_and(|token| {
            cookies
                .split(';')
                .filter_map(|c| c.trim().split_once('='))
                .any(|(name, value)| {
                    name == COOKIE && same(value.as_bytes(), hex(token).as_bytes())
                })
        })
    }

    /// Logs everyone out: the password changed.
    pub fn forget(&mut self) {
        self.token = None;
    }
}

fn hex(token: &Token) -> String<32> {
    let mut s = String::new();
    for b in token {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Compares without stopping at the first difference: how long it takes
/// must not tell how much was right.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: Token = [0xA5; 16];

    fn pass() -> PagePass {
        "Küche 7".try_into().unwrap()
    }

    fn cookie(o: Outcome) -> std::string::String {
        let Outcome::LoggedIn(c) = o else {
            panic!("{o:?}");
        };
        assert!(c.ends_with("SameSite=Lax"), "cut: {c}");
        c.split_once(';').unwrap().0.into()
    }

    #[test]
    fn the_right_password_logs_in() {
        let mut l = Logins::new();
        assert!(!l.knows(""));
        let c = cookie(l.log_in("Küche 7".as_bytes(), &pass(), 0, || TOKEN));
        assert!(l.knows(&c));
        assert!(l.knows(&std::format!("theme=dark; {c}")));
        // A second browser doesn't log the first one out.
        let again = l.log_in("Küche 7".as_bytes(), &pass(), 1, || [0; 16]);
        assert_eq!(cookie(again), c);
        l.forget();
        assert!(!l.knows(&c));
    }

    #[test]
    fn nothing_else_does() {
        let mut l = Logins::new();
        for (i, typed) in ["", "K", "küche 7", "Küche 7 "].into_iter().enumerate() {
            let now = i as u64 * WAIT_MS;
            let o = l.log_in(typed.as_bytes(), &pass(), now, || TOKEN);
            assert_eq!(o, Outcome::Wrong, "{typed}");
        }
        cookie(l.log_in(pass().as_bytes(), &pass(), 9000, || TOKEN));
        for c in ["babelbms", "babelbms=", "babelbms=a5", "other=a5a5", ";;=;"] {
            assert!(!l.knows(c), "{c}");
        }
    }

    #[test]
    fn a_wrong_one_costs_a_second() {
        let mut l = Logins::new();
        assert_eq!(l.log_in(b"x", &pass(), 5000, || TOKEN), Outcome::Wrong);
        let right = pass();
        let early = l.log_in(right.as_bytes(), &right, 5999, || TOKEN);
        assert_eq!(early, Outcome::Wait);
        cookie(l.log_in(right.as_bytes(), &right, 6000, || TOKEN));
    }

    #[test]
    fn garbage_never_panics() {
        let mut l = Logins::new();
        cookie(l.log_in(pass().as_bytes(), &pass(), 0, || TOKEN));
        checked_bytes::garbage::feed(&[b"babelbms=a5a5; a=b"], |input| {
            let _ = l.log_in(input, &pass(), 1, || TOKEN);
            if let Ok(text) = core::str::from_utf8(input) {
                assert!(!l.knows(text));
            }
        });
    }
}
