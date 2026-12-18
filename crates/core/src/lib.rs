//! burndeck-core: the pure logic of burndeck.
//!
//! No Win32, no network, no clock, no environment: every instant, path and
//! time-zone offset is passed in by the caller. The crate is used by
//! `burndeck-collect` (which produces [`Reading`]s) and by the `burndeck`
//! app (which draws a [`Board`]).
//!
//! Data flow:
//!
//! ```text
//! collector ── Result<Reading, FetchError> ──▶ AccountState::apply ──▶ store::save_state
//!                                                   │ (changed)
//!                                                   └─▶ History::record_reading ─▶ store::append_sample
//!
//! Config + [AccountState] + History + now + LocalClock ──▶ build_board ──▶ Board ──▶ UI
//! ```
//!
//! Nothing a provider or a file on disk can contain makes this crate panic:
//! timestamps are range-checked where they enter ([`normalize::sane_epoch`])
//! and all instant arithmetic saturates.
//!
//! Units: instants are UTC seconds ([`EpochSecs`]), usage is a fraction
//! `0.0..=1.0`, window lengths are minutes, pace durations are hours.
//! See `API.md` next to this crate for a compact reference.

pub mod board;
pub mod config;
pub mod fmt;
pub mod model;
pub mod normalize;
pub mod pace;
pub mod store;
pub mod time;

pub use board::{
    build_board, derive_trust, AccountView, Board, CaptionKind, NextCapsule, WindowView,
};
pub use config::{
    AccountConfig, Config, ConfigError, Detected, Dock, General, MetricDisplay, Position, Rail,
    RailCaption, RailDensity, ThemePref, UiState,
};
pub use model::{
    AccountState, FetchError, FetchErrorClass, Provider, Reading, SourceKind, SourcePref, Trust,
    UsageWindow, WindowKind,
};
pub use normalize::{classify_window, Effective, WindowSelection};
pub use pace::{Band, Pace, Prior};
pub use store::{History, Sample, StoreError};
pub use time::{parse_iso8601, to_iso8601, EpochSecs, LocalClock, Weekday};
