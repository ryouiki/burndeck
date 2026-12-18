//! burndeck: the edge-rail UI. See docs/architecture.md.
//!
//! - [`geom`], [`theme`], [`layout`]: pure data and arithmetic.
//! - [`gfx`]: Direct2D / DirectWrite / WIC behind a safe drawing API.
//! - [`draw`]: paints a [`burndeck_core::Board`] through `gfx`.
//! - [`render`]: a view rendered offscreen into a bitmap.
//! - [`demo`]: boards built through the real core API, for renders and tests.
//! - [`model`]: the shared model the window draws from and a feeder (the
//!   collector worker, or the demo) writes to.
//! - [`win`]: Win32 windows, input, shell and registry behind safe functions.
//! - [`ui`]: the live window: rail, hover card, panel, tray icon.
//! - [`cli`]: argument parsing for the binary.
//!
//! `unsafe` is confined to [`gfx`] and [`win`].

pub mod cli;
pub mod demo;
pub mod draw;
pub mod geom;
pub mod gfx;
pub mod layout;
pub mod model;
pub mod render;
pub mod theme;
pub mod ui;
pub mod win;
