//! Battery screens for small displays: monochrome OLEDs and color LCDs.
//!
//! A screen is a [`Layout`]: blocks on a grid, moved around in the setup app
//! like the elements of an FPV on-screen display. Each [`Block`] is a
//! component (a number, a bar, a gauge, a graph ...) with its own settings.
//! There are two sets of components, `color_ui` for LCDs and `mono_ui` for
//! OLEDs; both fit themselves to the size of their block.
//!
//! The [`Engine`] smooths the values and says which blocks to redraw; the
//! firmware sends the pixels, and the setup app draws the same pixels into
//! its preview, from this same crate.
//!
//! [`panel`] knows the displays: sizes, controllers, and the commands that
//! start them.
#![no_std]

mod canvas;
mod color;
mod color_ui;
pub mod defaults;
mod draw;
mod engine;
mod font;
mod geom;
mod history;
mod layout;
mod metric;
mod mono_ui;
pub mod panel;
mod view;

pub use canvas::{Band, Canvas, Mono};
pub use color::{Ink, Palette, Rgb, Theme};
pub use engine::{Engine, MAX_GRAPHS};
pub use geom::Rect;
pub use layout::{
    Align, Block, CELL, Kind, Layout, MAX_BLOCKS, MAX_STOPS, MAX_TEXT, Stop, grid,
    parse_background, valid_text,
};
pub use metric::Metric;
