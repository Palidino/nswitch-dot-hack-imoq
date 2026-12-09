//! No output device (the `output` feature off, as on the Vita): the mixer
//! is rendered by whoever owns it ([`crate::Audio::render`] and the like),
//! and [`Output::open`] says there is none.

use std::sync::{Arc, Mutex};

use crate::Mixer;

pub struct Output {
    pub rate: u32,
    pub channels: u16,
}

impl Output {
    /// Never a device on this build.
    pub fn open(_mixer: Arc<Mutex<Mixer>>) -> Result<Output, String> {
        Err("built without an output device".into())
    }
}
