//! The opening movie's sound through piney-audio's mixer as vita-step
//! plays it (`Audio::movie_stream`), against the movie's own PCM: how far
//! the mixer's output is from the source.
//!
//! cargo run -p vita-step --example movie_sound_probe --release -- DISC.iso OUT_DIR [SECONDS]
fn main() {
    let mut args = std::env::args().skip(1);
    let disc = args.next().expect("DISC.iso");
    let out = std::path::PathBuf::from(args.next().expect("OUT_DIR"));
    let secs: f64 = args.next().map_or(20.0, |s| s.parse().expect("SECONDS"));
    let mut iso = piney_data::iso::Iso::open(&disc).expect("disc");
    let mut m = piney_mpeg::movie::Movie::open(&mut iso, "PSS/OPENING.PSS").expect("movie");
    let a = m.take_audio().expect("sound");
    println!("source: {} Hz, {} channels, {} samples", a.rate, a.channels, a.samples.len());
    let audio = piney_audio::Audio::headless(&disc).expect("audio");
    audio.set_streamed(true);
    let n = (secs * 48_000.0) as usize * 2;
    let src: Vec<i16> = a.samples[..n.min(a.samples.len())].to_vec();
    audio.movie_stream(piney_data::pcm::Pcm::movie("PSS/OPENING.PSS", a.samples.clone()));
    let mut pcm = vec![0i16; src.len()];
    for part in pcm.chunks_mut(2 * 800) {
        audio.render(part);
        audio.frame();
    }
    // The mixer's output against the source, best lag and gain.
    let mut best = (f64::MAX, 0usize);
    for lag in 0..200 {
        let (mut e, mut s) = (0f64, 0f64);
        for i in (0..src.len().saturating_sub(2 * lag)).step_by(7) {
            let d = f64::from(pcm[i + 2 * lag]) - f64::from(src[i]);
            e += d * d;
            s += f64::from(src[i]) * f64::from(src[i]);
        }
        let r = e / s.max(1.0);
        if r < best.0 {
            best = (r, lag);
        }
    }
    println!("mixer vs source: error {:.4} of the source's power at a lag of {} samples", best.0, best.1);
    let peak = |p: &[i16]| p.iter().map(|v| i32::from(*v).abs()).max().unwrap_or(0);
    println!("peaks: source {} mixer {}", peak(&src), peak(&pcm));
    std::fs::create_dir_all(&out).expect("out");
    piney_audio::wav::write(&out.join("source.wav"), &src, 48_000, 2).expect("wav");
    piney_audio::wav::write(&out.join("mixer.wav"), &pcm, 48_000, 2).expect("wav");
}
