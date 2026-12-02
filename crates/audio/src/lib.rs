//! archentic audio: recording and playback through PipeWire.
//!
//! The service `archentic-audio` (step 4) connects to the core as surface `audio`: it records
//! while the talk key is held, sends the recording to `stt`, asks the core, and speaks the
//! answer sentence by sentence through `tts`. Modules:
//!
//! - `config`: `~/.config/archentic/audio.toml`
//! - `conn`: connection to the core with reconnect
//! - `engine`: the PipeWire engine of the service (warm capture with pre-roll, playback queue)
//! - `speech`: async clients for `stt` and `tts`, pronunciation table
//! - `dsp`: resampling, silence detection, WAV in memory
//! - `service`: the controller that ties it all together
//!
//! `pw`, `http` and `signal` belong to the step-3 trial (`trial-audio`).

pub mod config;
pub mod conn;
pub mod dsp;
pub mod engine;
pub mod http;
pub mod pw;
pub mod service;
pub mod signal;
pub mod speech;
