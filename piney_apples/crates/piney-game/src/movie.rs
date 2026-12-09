//! A PSS movie on the screen as the game plays one (`ccDecodeMpeg`): the
//! title's logos and opening, and the launcher's logos.

use std::path::Path;

use piney_data::save::SaveData;
use piney_draw::Frame;
use piney_input::{Buttons, Pad};
use piney_mpeg::movie::{Movie, VBLANKS_PER_PICTURE};

use crate::mode::Event;

/// A PSS movie as `ccDecodeMpeg` plays it: each picture shown for two
/// frames, the sound started with the first; OK, cancel or START stops it
/// once twelve pictures are decoded.
pub struct Playing {
    movie: Movie,
    /// The picture on screen, and the frames it has been up.
    frame: Frame,
    shown: u32,
    /// Whether its sound is played.
    audio: bool,
}

/// How a frame of a movie went.
pub enum Played {
    Showing(Frame),
    Ended,
    Skipped,
}

impl Playing {
    pub fn open(iso: &Path, path: &str, audio: bool, events: &mut Vec<Event>) -> Result<Playing, String> {
        let disc = crate::open_disc(iso).map_err(|e| format!("{}: {e}", iso.display()))?;
        let mut movie = Movie::stream(disc, path).map_err(|e| format!("{path}: {e}"))?;
        let first = movie.next_frame().map_err(|e| format!("{path}: {e}"))?.unwrap_or_else(Frame::new);
        let a = movie.take_audio();
        let audio = audio && a.is_some();
        if let Some(a) = a.filter(|_| audio) {
            events.push(Event::MovieAudio(a.samples));
        }
        Ok(Playing { movie, frame: first, shown: 0, audio })
    }

    /// The sound read from the disc since the last call, queued after
    /// what plays ([`Event::StreamPcm`]): the movie streams.
    pub fn more_audio(&mut self, events: &mut Vec<Event>) {
        if !self.audio {
            return;
        }
        match self.movie.more_audio() {
            Ok(pcm) if !pcm.is_empty() => events.push(Event::StreamPcm(pcm)),
            Ok(_) => {}
            Err(e) => tracing::warn!("movie sound: {e}"),
        }
    }

    /// A frame, OK and cancel as the save assigns them.
    pub fn step(&mut self, pad: &Pad, save: &SaveData) -> Played {
        let stop = u32::from(save.assign_pad_ok()) | u32::from(save.assign_pad_cancel()) | Buttons::START.bits();
        self.step_stopped_by(pad, stop)
    }

    /// A frame, the buttons in `stop` stopping it.
    pub fn step_stopped_by(&mut self, pad: &Pad, stop: u32) -> Played {
        if pad.push.bits() & stop != 0 && self.movie.skippable() {
            return Played::Skipped;
        }
        if self.shown == VBLANKS_PER_PICTURE {
            self.shown = 0;
            match self.movie.next_frame() {
                Ok(Some(f)) => self.frame = f,
                Ok(None) => return Played::Ended,
                Err(e) => {
                    tracing::warn!("movie: {e}");
                    return Played::Ended;
                }
            }
        }
        self.shown += 1;
        Played::Showing(self.frame.clone())
    }
}
