//! The opening movie's cost a picture on a PC: decoding, the IPU's colour
//! conversion and the frame drawn, timed apart.
//!
//! `STREAM=1` reads it as the game does, a piece at a time (`Movie::stream`);
//! the pictures and sound should hash the same.
//!
//! cargo run -p vita-step --example movie_probe --release -- DISC.iso [PICTURES] [FILE]

use std::time::{Duration, Instant};

fn main() {
    let mut args = std::env::args().skip(1);
    let disc = args.next().expect("DISC.iso");
    let n: usize = args.next().map_or(300, |a| a.parse().expect("PICTURES"));
    let file = args.next().unwrap_or_else(|| "PSS/OPENING.PSS".into());
    if std::env::var_os("SLICES").is_some() {
        let _ = piney_mpeg::decoder::SLICE_HELPERS.set(&[|| {}, || {}]);
    }
    if std::env::var_os("WORKER").is_some() {
        let _ = piney_mpeg::movie::WORKER_SETUP.set(|| {});
    }
    let mut iso = piney_data::iso::Iso::open(&disc).expect("disc");
    let t = Instant::now();
    let stream = std::env::var_os("STREAM").is_some();
    let mut movie = if stream {
        piney_mpeg::movie::Movie::stream(iso, &file).expect("movie")
    } else {
        piney_mpeg::movie::Movie::open(&mut iso, &file).expect("movie")
    };
    let mut sound: Vec<i16> = movie.take_audio().map(|a| a.samples).unwrap_or_default();
    println!("open {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    let (mut dec, mut csc, mut draw) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    let mut got = 0;
    let mut extent = (usize::MAX, 0usize, usize::MAX, 0usize);
    let mut outside = 0usize;
    let mut digest = std::collections::hash_map::DefaultHasher::new();
    for _ in 0..n {
        let t = Instant::now();
        let Some(p) = movie.next_picture().expect("decode") else { break };
        sound.extend(movie.more_audio().expect("sound"));
        dec += t.elapsed();
        std::hash::Hash::hash(&(&p.y, &p.cb, &p.cr), &mut digest);
        std::hash::Hash::hash(&(movie.frames_decoded(), movie.skippable()), &mut digest);
        // Where the picture has content: rows and columns any of whose luma
        // is above black (16) by more than noise.
        let lit = |v: u8| v > 24;
        let rows: Vec<usize> = (0..p.height).filter(|&y| p.y[y * p.width..(y + 1) * p.width].iter().any(|&v| lit(v))).collect();
        let cols: Vec<usize> = (0..p.width).filter(|&x| (0..p.height).any(|y| lit(p.y[y * p.width + x]))).collect();
        if let (Some(r0), Some(r1), Some(c0), Some(c1)) = (rows.first(), rows.last(), cols.first(), cols.last()) {
            extent = (extent.0.min(*r0), extent.1.max(*r1), extent.2.min(*c0), extent.3.max(*c1));
            // A 16:9 band in the 4:3 picture: rows 56..392.
            if *r0 < 56 || *r1 >= 392 {
                outside += 1;
            }
        }
        let t = Instant::now();
        let rgba = if std::env::var_os("NO_CSC").is_some() { Vec::new() } else { p.to_rgba() };
        csc += t.elapsed();
        std::hint::black_box(&rgba);
        let t = Instant::now();
        if std::env::var_os("NO_CSC").is_none() { std::hint::black_box(piney_mpeg::movie::draw(&p)); }
        draw += t.elapsed();
        got += 1;
    }
    println!("pictures with content outside a 16:9 band: {outside}");
    println!("content: rows {}..={} columns {}..={}", extent.0, extent.1, extent.2, extent.3);
    let ms = |d: Duration| d.as_secs_f64() * 1e3 / got as f64;
    println!("{got} pictures: decode {:.2} ms, csc {:.2} ms, draw (csc + frame) {:.2} ms a picture; pictures {:016x}", ms(dec), ms(csc), ms(draw), std::hash::Hasher::finish(&digest));
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&sound, &mut h);
    println!("sound: {} samples, {:016x}", sound.len(), std::hash::Hasher::finish(&h));
}
