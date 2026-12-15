//! pcompanion: a drum machine with a step sequencer, a node of the recorder on a LAN.
//!
//! The library holds everything that makes sound - kits, patterns, the sequencer and
//! the mix - without JACK or a window, so it can be tested offline; `main.rs` connects
//! it to JACK and `gui.rs` (in the binary) draws the window. Filters, oscillators and
//! effects come from `dsp` in the recorder repository.

#![warn(missing_docs)]

pub mod config;
pub mod engine;
pub mod kit;
pub mod midi;
pub mod pattern;
pub mod sound;

#[cfg(test)]
mod tests;
