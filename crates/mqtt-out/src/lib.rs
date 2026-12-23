//! The battery over MQTT: to a broker on the home network, and from there to
//! Home Assistant, Node-RED and the like.
//!
//! The board only publishes. On topics under its own name
//! (`babelbms-1a2b`):
//!
//! | Topic | Payload |
//! |---|---|
//! | `babelbms-1a2b/state` | the reading as JSON ([`Reading`]), every [`EVERY_SECS`] seconds |
//! | `babelbms-1a2b/available` | `online`, or `offline` without fresh BMS data and, as the broker's last will, without the board. Retained |
//! | `homeassistant/device/babelbms-1a2b/config` | what the values are, for Home Assistant ([`discovery`]). Retained |
//!
//! The reading itself isn't retained: a broker would hand out an old one as
//! if it was new.
//!
//! - [`settings`]: the broker, as saved in flash
//! - [`packet`]: the few MQTT 3.1.1 packets this takes
//! - [`discovery`]: the message Home Assistant sets its sensors up from
#![no_std]

pub mod discovery;
pub mod packet;
mod reading;
pub mod settings;

use core::fmt::Write;

use heapless::String;

pub use reading::{MAX_READING, Reading};
pub use settings::Settings;

/// How often a reading is published.
pub const EVERY_SECS: u64 = 10;
/// The broker sends the last will when it heard nothing for one and a half
/// times this long.
pub const KEEP_ALIVE_SECS: u16 = 30;

pub const ONLINE: &str = "online";
pub const OFFLINE: &str = "offline";

/// Longest topic, with a [`onboard_web::home::HostName`] in it.
pub const MAX_TOPIC: usize = 48;
pub type Topic = String<MAX_TOPIC>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topics {
    pub state: Topic,
    pub available: Topic,
    pub discovery: Topic,
}

impl Topics {
    /// The topics of the board named `host`.
    pub fn new(host: &str) -> Self {
        let topic = |before: &str, after: &str| {
            let mut t = Topic::new();
            let _ = write!(t, "{before}{host}{after}");
            t
        };
        Self {
            state: topic("", "/state"),
            available: topic("", "/available"),
            discovery: topic("homeassistant/device/", "/config"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_fit_the_longest_name() {
        let t = Topics::new("babelbms-1a2b");
        assert_eq!(t.state, "babelbms-1a2b/state");
        assert_eq!(t.available, "babelbms-1a2b/available");
        assert_eq!(t.discovery, "homeassistant/device/babelbms-1a2b/config");
        let long = "x".repeat(onboard_web::home::HostName::new().capacity());
        assert!(Topics::new(&long).discovery.ends_with("/config"));
    }
}
