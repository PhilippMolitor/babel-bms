//! The battery over MQTT: to a broker on the home network, and from there to
//! Home Assistant, Node-RED and the like.
//!
//! The board only publishes. On topics that start with its own name
//! (`babelbms-1a2b`), or with the prefix from the settings:
//!
//! | Topic | Payload |
//! |---|---|
//! | `babelbms-1a2b/state` | the reading as JSON ([`Reading`]), every 10 seconds or as set |
//! | `babelbms-1a2b/available` | `online`, or `offline` without fresh BMS data and, as the broker's last will, without the board. Retained |
//! | `homeassistant/device/babelbms-1a2b/config` | what the values are, for Home Assistant ([`discovery`]). Always under the board's name. Retained, and empty while discovery is off, which removes the device there |
//!
//! The reading itself isn't retained unless [`Settings::retain`] says so: a
//! broker hands out an old one as if it was new, and only `available` tells
//! that it isn't.
//!
//! - [`settings`]: the broker, as saved in flash
//! - [`packet`]: the few MQTT 3.1.1 packets this takes
//! - [`discovery`]: the message Home Assistant sets its sensors up from
#![no_std]

pub mod discovery;
mod pace;
pub mod packet;
mod reading;
pub mod settings;

use core::fmt::Write;

use heapless::String;

pub use pace::Pace;
pub use reading::{MAX_READING, Reading};
pub use settings::Settings;

/// Longest time until `available` says that the readings stopped, and
/// between two packets to the broker.
pub const CHECK_SECS: u64 = 10;
/// The broker sends the last will when it heard nothing for one and a half
/// times this long.
pub const KEEP_ALIVE_SECS: u16 = 30;

pub const ONLINE: &str = "online";
pub const OFFLINE: &str = "offline";

/// Longest topic: [`settings::MAX_PREFIX`] and `/available`.
pub const MAX_TOPIC: usize = settings::MAX_PREFIX + 10;
pub type Topic = String<MAX_TOPIC>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topics {
    pub state: Topic,
    pub available: Topic,
    pub discovery: Topic,
}

impl Topics {
    /// The topics of the board named `host`; `prefix` as in [`Settings`].
    pub fn new(host: &str, prefix: &str) -> Self {
        let topic = |args: core::fmt::Arguments<'_>| {
            let mut t = Topic::new();
            let _ = t.write_fmt(args);
            t
        };
        let prefix = if prefix.is_empty() { host } else { prefix };
        Self {
            state: topic(format_args!("{prefix}/state")),
            available: topic(format_args!("{prefix}/available")),
            discovery: topic(format_args!("homeassistant/device/{host}/config")),
        }
    }

    /// Which of these the broker still keeps something on that nobody
    /// updates any more, after the settings changed from `before` to `now`.
    pub fn left_behind(&self, before: &Settings, now: &Settings) -> [Option<&str>; 2] {
        let moved = before.prefix != now.prefix;
        [
            (before.retain && (moved || !now.retain)).then_some(self.state.as_str()),
            moved.then_some(self.available.as_str()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_fit_the_longest_name() {
        let t = Topics::new("babelbms-1a2b", "");
        assert_eq!(t.state, "babelbms-1a2b/state");
        assert_eq!(t.available, "babelbms-1a2b/available");
        assert_eq!(t.discovery, "homeassistant/device/babelbms-1a2b/config");
        let long = "x".repeat(onboard_web::home::HostName::new().capacity());
        let prefix = "p".repeat(settings::MAX_PREFIX);
        let t = Topics::new(&long, &prefix);
        assert!(t.discovery.ends_with("/config"));
        assert!(t.available.ends_with("/available"));
    }

    #[test]
    fn a_prefix_replaces_the_name_except_for_home_assistant() {
        let t = Topics::new("babelbms-1a2b", "home/garage");
        assert_eq!(t.state, "home/garage/state");
        assert_eq!(t.available, "home/garage/available");
        assert_eq!(t.discovery, "homeassistant/device/babelbms-1a2b/config");
    }

    #[test]
    fn cleans_up_what_the_broker_kept() {
        let kept = Settings {
            retain: true,
            ..Settings::DEFAULT
        };
        let moved = Settings {
            prefix: "garage".try_into().unwrap(),
            ..kept.clone()
        };
        let t = Topics::new("bb", "");
        let (state, available) = (Some("bb/state"), Some("bb/available"));
        assert_eq!(t.left_behind(&kept, &kept), [None, None]);
        assert_eq!(t.left_behind(&kept, &Settings::DEFAULT), [state, None]);
        assert_eq!(t.left_behind(&kept, &moved), [state, available]);
        assert_eq!(t.left_behind(&Settings::DEFAULT, &moved), [None, available]);
    }
}
