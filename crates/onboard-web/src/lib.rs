//! The `no_std` logic behind BabelBMS's WiFi: the hotspot, the home network
//! and the web UI on both.
//!
//! - [`bundle`]: the web app's files in the `web` flash partition.
//! - [`update`]: checks and routes a firmware image uploaded over WiFi.
//! - [`dns`]: answers every DNS question with the board's address, so
//!   phones open the setup page by themselves (captive portal).
//! - [`boots`]: counts quick resets in a row; three start the hotspot.
//! - [`home`]: the home network the board joins, and the networks in range.
//! - [`login`]: the password for the setup page on the home network.
//! - [`mdns`]: answers the board's `.local` name on the home network.
//! - [`origin`]: tells requests from the board's own page from others.
//! - [`wifi`]: the hotspot's name and password, as saved in flash.
//! - [`words`]: records of any length as the whole words flash writes.
//!
//! The firmware only moves bytes between these and the flash or the network.
#![cfg_attr(not(any(feature = "std", test)), no_std)]

pub mod boots;
pub mod bundle;
pub mod crc32;
pub mod dns;
pub mod home;
pub mod login;
pub mod mdns;
pub mod origin;
pub mod update;
pub mod wifi;
pub mod words;

/// Flash sector size: every region here is erased and written in sectors.
pub const SECTOR: usize = 4096;
