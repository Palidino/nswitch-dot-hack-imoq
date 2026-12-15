//! The player: what `ccDecodeMpeg` (DEMO.PRG 0x00409df0) shows and plays, for
//! the runtime to drive on its own frame clock (`docs/formats/pss.md`, "The
//! player"). Each picture fills the whole screen as one bilinear sprite
//! ([`draw`]), no letterbox or crop. Pacing is by vblank, not time stamps: a
//! picture lasts [`VBLANKS_PER_PICTURE`] frames, the display and audio
//! starting together once two pictures (and the audio) are ready. OK, cancel
//! or START skip once the decoder's `frameCount` is at least 11
//! ([`Movie::skippable`]).

use std::collections::VecDeque;

use piney_data::iso::Iso;
use piney_data::pss::{self, SoundHeader};
use piney_data::{Error, Result};
use piney_draw::{
    AlphaTest, Cmd, Depth, DrawState, Filter, Frame, Prim, PrimKind, Rgba, Scissor, TexFunc, TexRef, TexState, Upload,
    UploadFormat, Vertex, Wrap,
};

use crate::decoder::{Decoder, Picture, Sequence};

/// Frames of the game's 60 Hz clock each picture stays up (an even and an
/// odd field, `vblankHandler` demo.prg 0x0040ad40).
pub const VBLANKS_PER_PICTURE: u32 = 2;

/// `readMpeg` (demo.prg 0x00409fe0) takes a skip once `frameCount >= 11`.
pub const SKIP_FRAME_COUNT: u32 = 11;

/// Pictures the game's decoder keeps ready beyond the one shown: `voBuf`
/// holds two (`voBufCreate(voBuf, 2)` in `initAll`).
pub const AHEAD: usize = 2;

/// START in `ccPad`'s bits; the other two skip buttons are the save's
/// `assignPADok` and `assignPADcancel` (+0x840e, +0x8410).
pub const PAD_START: u32 = 0x800;

/// The Upload id [`draw`] gives the picture.
pub const UPLOAD_ID: u32 = 1;

/// The game's movie name to its disc path, as `strFileOpen` (demo.prg
/// 0x0040b560) builds it: `\PSS\` + the name upper-cased (`logo_b.pss` ->
/// `PSS/LOGO_B.PSS`).
pub fn disc_path(name: &str) -> String {
    format!("PSS/{}", name.to_ascii_uppercase())
}

/// A movie's sound as the SPU2 plays it: 16-bit PCM at `rate`, `channels`
/// interleaved (left, right, left, ...). It goes to core 0's sound data
/// input at full volume (`changeInputVolume(0x7fff)`: BVOLL = BVOLR =
/// 0x7fff) and on through the master volumes like any streamed sound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovieAudio {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<i16>,
    /// The stream's `SShd` header as it is on the disc.
    pub header: SoundHeader,
}

impl MovieAudio {
    /// Sample frames (one sample of every channel).
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels.max(1))
    }

    /// Sample frames `from..from + n`, interleaved, fewer at the end.
    pub fn chunk(&self, from: usize, n: usize) -> &[i16] {
        let ch = usize::from(self.channels.max(1));
        let a = (from * ch).min(self.samples.len());
        let b = ((from + n) * ch).min(self.samples.len());
        &self.samples[a..b]
    }
}

/// Set by a runner that decodes movies on a thread of their own (vita-step,
/// which pins it to a core): each movie's worker calls it first. Unset,
/// pictures decode on the caller's thread as it asks for them.
pub static WORKER_SETUP: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// The worker's nanoseconds decoding, and its pictures.
pub static DECODE_TIMES: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Where the pictures come from.
enum Source {
    Here(Decoder),
    /// A worker decoding ahead ([`WORKER_SETUP`]): its pictures, and the
    /// count it made once it has reached the end (`u32::MAX` before).
    Worker { rx: std::sync::mpsc::Receiver<Result<Picture>>, made: std::sync::Arc<std::sync::atomic::AtomicU32> },
    /// A copy of a worker's movie: it makes no more pictures.
    Copied,
}

/// A PSS movie, decoded as it is played. A copy of one decoded here is
/// whole; a copy of one a worker decodes or of a streamed one makes no
/// more pictures (a save state holds a movie by where it is, and a load
/// opens it again: see piney-game's `movie::At`).
pub struct Movie {
    decoder: Source,
    sequence: Sequence,
    ahead: VecDeque<Picture>,
    ended: bool,
    shown: u32,
    audio: Option<MovieAudio>,
    /// A streamed movie's reading ([`Movie::stream`]).
    feed: Option<std::sync::Arc<std::sync::Mutex<Feed>>>,
}

impl Clone for Movie {
    fn clone(&self) -> Self {
        let decoder = match &self.decoder {
            Source::Here(d) => Source::Here(d.clone()),
            _ => Source::Copied,
        };
        let ended = self.ended || !matches!(decoder, Source::Here(_)) || self.feed.is_some();
        Movie {
            decoder,
            sequence: self.sequence.clone(),
            ahead: self.ahead.clone(),
            ended,
            shown: self.shown,
            audio: self.audio.clone(),
            feed: None,
        }
    }
}

impl PartialEq for Movie {
    fn eq(&self, o: &Self) -> bool {
        let same_source = match (&self.decoder, &o.decoder) {
            (Source::Here(a), Source::Here(b)) => a == b,
            (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
        };
        same_source
            && self.sequence == o.sequence
            && self.ahead == o.ahead
            && self.ended == o.ended
            && self.shown == o.shown
            && self.audio == o.audio
    }
}

impl Eq for Movie {}

impl Movie {
    /// Open the movie at `path` on the disc (`PSS/OPENING.PSS`; see
    /// [`disc_path`] for the game's own names).
    pub fn open(iso: &mut Iso, path: &str) -> Result<Movie> {
        Movie::from_demuxed(pss::demux_owned(iso.read_path(path)?)?)
    }

    /// The movie at `path` read from the disc as it plays, a piece at a
    /// time: never the whole file at once (`OPENING.PSS` is 77 MB, a block
    /// the Vita's heap no longer had once the game had run a while). Its
    /// sound comes the same way: [`Movie::take_audio`] has what has been
    /// read so far, [`Movie::more_audio`] what was read since.
    pub fn stream(mut iso: Iso, path: &str) -> Result<Movie> {
        use std::sync::{Arc, Mutex};
        let entry = iso.find(path)?;
        let size = u64::from(entry.size);
        let demux = pss::StreamDemux::new(size, reader(iso, entry)?);
        let feed = Arc::new(Mutex::new(Feed { demux, sound: SoundFeed::default() }));
        let f = feed.clone();
        let mut decoder = Decoder::streaming(Box::new(move || lock(&f).next_video()));
        let sequence = decoder.read_sequence()?.clone();
        let audio = lock(&feed).sound.take()?;
        let decoder = match WORKER_SETUP.get() {
            Some(&setup) => worker(decoder, setup)?,
            None => Source::Here(decoder),
        };
        Ok(Movie { decoder, sequence, ahead: VecDeque::new(), ended: false, shown: 0, audio, feed: Some(feed) })
    }

    /// A movie from the bytes of a PSS file.
    pub fn from_pss(bytes: &[u8]) -> Result<Movie> {
        Movie::from_demuxed(pss::demux(bytes)?)
    }

    fn from_demuxed(d: pss::Pss) -> Result<Movie> {
        let audio = match &d.audio {
            Some(a) if a.kind == 0xa0 => Some(MovieAudio {
                rate: a.header.rate as u32,
                channels: a.header.channels as u16,
                samples: a.pcm()?,
                header: a.header,
            }),
            Some(a) => return Err(Error::Format(format!("PSS audio kind {:02x} (only PCM)", a.kind))),
            None => None,
        };
        let mut decoder = Decoder::new(d.video);
        let sequence = decoder.read_sequence()?.clone();
        let decoder = match WORKER_SETUP.get() {
            Some(&setup) => worker(decoder, setup)?,
            None => Source::Here(decoder),
        };
        Ok(Movie { decoder, sequence, ahead: VecDeque::new(), ended: false, shown: 0, audio, feed: None })
    }

    pub fn width(&self) -> usize {
        usize::from(self.sequence.width)
    }

    pub fn height(&self) -> usize {
        usize::from(self.sequence.height)
    }

    /// The frame rate the stream's sequence header gives (30 for every
    /// PSS here). The game does not use it: it shows a picture every
    /// [`VBLANKS_PER_PICTURE`] vblanks.
    pub fn frame_rate(&self) -> f64 {
        let (n, d) = self.sequence.frame_rate();
        f64::from(n) / f64::from(d.max(1))
    }

    pub fn sequence(&self) -> &Sequence {
        &self.sequence
    }

    /// Pictures the decoder has produced, in display order (the game's
    /// `frameCount` + 1).
    pub fn frames_decoded(&self) -> u32 {
        match &self.decoder {
            Source::Here(d) => d.output(),
            // What the decoder here would have made by now: [`AHEAD`]
            // beyond those shown, up to the movie's end.
            Source::Worker { made, .. } => {
                (self.shown + AHEAD as u32).min(made.load(std::sync::atomic::Ordering::Acquire))
            }
            Source::Copied => self.shown + self.ahead.len() as u32,
        }
    }

    /// Pictures handed out by [`Movie::next_picture`] / [`Movie::next_frame`].
    pub fn frames_shown(&self) -> u32 {
        self.shown
    }

    /// Whether a push of OK, cancel or START stops the movie now: the
    /// decoder, which runs [`AHEAD`] pictures ahead of the display, has
    /// produced the picture with index [`SKIP_FRAME_COUNT`].
    pub fn skippable(&self) -> bool {
        self.frames_decoded() > SKIP_FRAME_COUNT
    }

    /// The next picture to show, in display order; None once the movie
    /// has ended.
    pub fn next_picture(&mut self) -> Result<Option<Picture>> {
        let p = match &mut self.decoder {
            Source::Here(d) => {
                while !self.ended && self.ahead.len() <= AHEAD {
                    match d.next_picture()? {
                        Some(p) => self.ahead.push_back(p),
                        None => self.ended = true,
                    }
                }
                self.ahead.pop_front()
            }
            Source::Worker { rx, .. } => match rx.recv() {
                Ok(p) => Some(p?),
                Err(_) => None,
            },
            Source::Copied => self.ahead.pop_front(),
        };
        self.shown += p.is_some() as u32;
        Ok(p)
    }

    /// A movie just opened put where its next [`Movie::next_picture`]
    /// returns picture `n` (from 0) and leaves it as `n + 1` calls would
    /// have: the pictures before are not made ([`Decoder::skip_to`]).
    pub fn seek(&mut self, n: u32) -> Result<()> {
        if self.shown != 0 || !self.ahead.is_empty() {
            return Err(Error::Format("a seek in a movie already playing".into()));
        }
        let Source::Here(d) = &mut self.decoder else {
            return Err(Error::Format("a seek in a movie not decoded here".into()));
        };
        d.skip_to(n)?;
        self.shown = n;
        Ok(())
    }

    /// The next picture as the frame the runtime draws ([`draw`]).
    pub fn next_frame(&mut self) -> Result<Option<Frame>> {
        Ok(self.next_picture()?.map(|p| draw(&p)))
    }

    /// The movie's sound, if it has any (`OPENING.PSS`).
    pub fn audio(&self) -> Option<&MovieAudio> {
        self.audio.as_ref()
    }

    /// The sound, moved out (for handing to the audio engine whole; a
    /// streamed movie's, as much as has been read).
    pub fn take_audio(&mut self) -> Option<MovieAudio> {
        self.audio.take()
    }

    /// A streamed movie's sound read since the last call (interleaved, as
    /// [`MovieAudio::samples`]); empty when there is none, or while the
    /// decoder is reading the disc: the caller does not wait for the read
    /// (on the Vita a 256 KB read of the card held the game's frame up to
    /// 100 ms), the sound being read seconds ahead of its playing.
    pub fn more_audio(&mut self) -> Result<Vec<i16>> {
        let Some(f) = &self.feed else { return Ok(Vec::new()) };
        let mut feed = match f.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return Ok(Vec::new()),
        };
        Ok(feed.sound.take()?.map(|a| a.samples).unwrap_or_default())
    }
}

/// The file's bytes read in order by a thread of their own, up to
/// [`READ_AHEAD_BYTES`] ahead of their use: the decoder, with little time
/// to spare a picture, never waits for the card (a 256 KB read took it
/// tens of ms on the Vita, and made frames late).
#[allow(clippy::type_complexity)]
fn reader(mut iso: Iso, entry: piney_data::iso::Entry) -> Result<Box<dyn FnMut(u64, usize) -> Result<Vec<u8>> + Send>> {
    const PIECE: usize = 128 << 10;
    let size = u64::from(entry.size);
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<Vec<u8>>>(READ_AHEAD_BYTES / PIECE);
    std::thread::Builder::new()
        .name("movie-read".into())
        .stack_size(64 << 10)
        .spawn(move || {
            let mut at = 0u64;
            while at < size {
                let piece = iso.read_at(&entry, at, PIECE);
                let stop = !matches!(&piece, Ok(b) if !b.is_empty());
                at += piece.as_ref().map_or(0, |b| b.len() as u64);
                if tx.send(piece).is_err() || stop {
                    return;
                }
            }
        })
        .map_err(|e| Error::Format(format!("movie read thread: {e}")))?;
    // Pieces handed over as asked for, whatever their size.
    let mut held: Vec<u8> = Vec::new();
    let mut pos = 0u64;
    Ok(Box::new(move |at, n| {
        if at != pos {
            return Err(Error::Format(format!("movie read at {at}, not {pos}")));
        }
        while held.len() < n {
            match rx.recv() {
                Ok(piece) => held.extend_from_slice(&piece?),
                Err(_) => break,
            }
        }
        let out: Vec<u8> = held.drain(..n.min(held.len())).collect();
        pos += out.len() as u64;
        Ok(out)
    }))
}

/// How far [`Movie::stream`]'s reading runs ahead of the decoder.
pub const READ_AHEAD_BYTES: usize = 4 << 20;

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A streamed PSS's reading, shared by the decoder (video) and the player
/// (sound).
struct Feed {
    demux: pss::StreamDemux,
    sound: SoundFeed,
}

impl Feed {
    /// The next piece of the video stream, the sound before it kept;
    /// None at the end of the file.
    fn next_video(&mut self) -> Result<Option<Vec<u8>>> {
        while let Some((stream, _pts, payload)) = self.demux.next_packet()? {
            match stream {
                pss::Stream::Video(0) => return Ok(Some(payload)),
                pss::Stream::Audio { kind, channel: 0 } => self.sound.push(kind, &payload)?,
                _ => {}
            }
        }
        Ok(None)
    }
}

/// Channel 0's sound as it is demultiplexed: its header once read, the
/// samples made since last taken, and the bytes of a block set not yet
/// whole. The same samples as [`pss::Audio::pcm`] of the whole.
#[derive(Default)]
struct SoundFeed {
    kind: Option<u8>,
    header: Option<SoundHeader>,
    raw: Vec<u8>,
    samples: Vec<i16>,
}

impl SoundFeed {
    fn push(&mut self, kind: u8, payload: &[u8]) -> Result<()> {
        if self.kind.is_some_and(|k| k != kind) {
            return Err(Error::Format("PSS: audio changes kind".into()));
        }
        if kind != 0xa0 {
            return Err(Error::Format(format!("PSS audio kind {kind:02x} (only PCM)")));
        }
        self.kind = Some(kind);
        self.raw.extend_from_slice(payload);
        if self.header.is_none() {
            if self.raw.len() < pss::Audio::HEADER {
                return Ok(());
            }
            self.header = Some(SoundHeader::parse(&self.raw)?.0);
            self.raw.drain(..pss::Audio::HEADER);
        }
        let Some(h) = self.header else { return Ok(()) };
        let ch = h.channels.max(1) as usize;
        let il = h.interleave as usize;
        if il == 0 || !il.is_multiple_of(2) {
            return Err(Error::Format("PSS: bad audio interleave".into()));
        }
        let set = il * ch;
        let whole = self.raw.len() / set * set;
        for blocks in self.raw[..whole].chunks_exact(set) {
            for i in 0..il / 2 {
                for c in 0..ch {
                    let at = c * il + 2 * i;
                    self.samples.push(i16::from_le_bytes([blocks[at], blocks[at + 1]]));
                }
            }
        }
        self.raw.drain(..whole);
        Ok(())
    }

    /// The samples made since the last take, with the header; None before
    /// the header (or with no sound).
    fn take(&mut self) -> Result<Option<MovieAudio>> {
        Ok(self.header.map(|header| MovieAudio {
            rate: header.rate as u32,
            channels: header.channels as u16,
            samples: std::mem::take(&mut self.samples),
            header,
        }))
    }
}

/// `decoder` on a thread of its own, [`AHEAD`] pictures ahead of the one
/// asked for; it stops at the end, on an error, or once the movie is
/// dropped.
fn worker(mut decoder: Decoder, setup: fn()) -> Result<Source> {
    use std::sync::atomic::{AtomicU32, Ordering};
    let (tx, rx) = std::sync::mpsc::sync_channel(AHEAD);
    let made = std::sync::Arc::new(AtomicU32::new(u32::MAX));
    let m = made.clone();
    std::thread::Builder::new()
        .name("movie".into())
        .stack_size(1 << 20)
        .spawn(move || {
            setup();
            loop {
                let t = std::time::Instant::now();
                let next = decoder.next_picture();
                DECODE_TIMES[0].fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
                DECODE_TIMES[1].fetch_add(1, Ordering::Relaxed);
                match next {
                    Ok(Some(p)) => {
                        if tx.send(Ok(p)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => {
                        m.store(decoder.output(), Ordering::Release);
                        return;
                    }
                    Err(e) => {
                        m.store(decoder.output(), Ordering::Release);
                        let _ = tx.send(Err(e));
                        return;
                    }
                }
            }
        })
        .map_err(|e| Error::Format(format!("movie thread: {e}")))?;
    Ok(Source::Worker { rx, made })
}

/// One picture as the game draws it (`setImageTag`, demo.prg 0x0040a940):
/// the IPU's RGBA32 image uploaded (PSMCT32), and one SPRITE over the whole
/// screen - TME, FST, no ABE; TEX0 DECAL with TCC 0; TEX1 bilinear
/// (MMAG = MMIN = 1); UV (0.5, 0.5) to (w + 0.5, h + 0.5); ZTST ALWAYS,
/// ZMSK - here from (0, 0) to (512, 448), the port's frame, in field mode
/// (`ccDecodeMpeg`'s `SetScreenMode(640, 448, 2)`). The game's
/// CLAMP register is left as it was (REPEAT over a 1024 x 1024 texture
/// whose rest is whatever VRAM holds); the edge texels are clamped here.
/// Whether [`draw`] hands over the decoder's planes ([`UploadFormat::Yuv420`])
/// instead of the IPU's RGBA: for a runner that converts on its GPU
/// (vita-step). The picture shown is the same.
pub static PLANES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn draw(picture: &Picture) -> Frame {
    let (w, h) = (picture.width as u16, picture.height as u16);
    let (format, pixels) = if PLANES.load(std::sync::atomic::Ordering::Relaxed) {
        let mut p = Vec::with_capacity(picture.y.len() + picture.cb.len() + picture.cr.len());
        p.extend_from_slice(&picture.y);
        p.extend_from_slice(&picture.cb);
        p.extend_from_slice(&picture.cr);
        (UploadFormat::Yuv420, p)
    } else {
        (UploadFormat::Psmct32, picture.to_rgba())
    };
    let mut f = Frame::new();
    f.clear = Rgba::BLACK;
    f.field_mode = true;
    f.uploads.push(Upload {
        id: UPLOAD_ID,
        width: w,
        height: h,
        format,
        pixels,
        clut: None,
    });
    let state = DrawState {
        blend: None,
        alpha_test: AlphaTest::Off,
        depth: Depth::NONE,
        texture: Some(TexState {
            tex: TexRef::Upload(UPLOAD_ID),
            func: TexFunc::Decal,
            use_alpha: false,
            filter: Filter::Linear,
            wrap: Wrap::Clamp,
        }),
        scissor: Scissor::FULL,
        fog: None,
    };
    let v = |x: f32, y: f32, u: f32, v: f32| Vertex { x, y, z: 0, u, v, rgba: Rgba::NEUTRAL };
    f.cmds.push(Cmd::Prim(Prim {
        kind: PrimKind::Sprite,
        gouraud: false,
        state,
        verts: vec![
            v(0.0, 0.0, 0.5, 0.5),
            v(f32::from(f.width), f32::from(f.height), f32::from(w) + 0.5, f32::from(h) + 0.5),
        ],
    }));
    f
}

#[cfg(test)]
mod tests {
    use super::disc_path;

    #[test]
    fn game_names_to_disc_paths() {
        assert_eq!(disc_path("logo_b.pss"), "PSS/LOGO_B.PSS");
        assert_eq!(disc_path("opening.pss"), "PSS/OPENING.PSS");
    }
}
