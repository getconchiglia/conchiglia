//! Conchiglia: a native library manager for DS and GBA games.
//!
//! Everything except [`ui`] is independent of the GUI and unit tested. What does
//! not depend on a computer either lives in `conchiglia-core`, which the launcher for
//! the Nintendo 3DS shares.

pub use conchiglia_core::{index, library, nds, playing, rename};

pub mod camera;
pub mod cloud;
pub mod covers;
pub mod duplicates;
pub mod emulator;
pub mod gamepad;
pub mod logging;
pub mod qr;
pub mod recognition;
pub mod saves;
pub mod scan;
pub mod sound;
pub mod store;
pub mod ui;
pub mod update;
