//! archentic audio: recording and playback through PipeWire.
//!
//! Step 3 holds only trial c (`trial-audio`): record, play, measure latency, stream TTS,
//! send recordings to STT. The audio service of step 4 builds on these modules.

pub mod cpal_io;
pub mod http;
pub mod pw;
pub mod signal;
