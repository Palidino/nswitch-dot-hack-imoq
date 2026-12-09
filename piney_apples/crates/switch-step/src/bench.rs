//! What the Vita's CPU costs next to a PC's: plain operations (float maths,
//! libm, the allocator, a HashMap, 64-bit division, memcpy), then the
//! opening cutscene (`Session::new_game_opening`) stepped and batched with
//! nothing drawn. Each line is ns an operation or ms a frame; the same file
//! runs on the Mac (`examples/bench.rs`), and an operation far slower on
//! the console than the rest is the one to look at.

use std::collections::HashMap;
use std::hint::black_box;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use piney_data::archive::Archive;
use piney_desktop::soft::{self, Assets};
use piney_game::{Mode, Session};
use piney_input::{Pad, Raw};

/// Allocations so far, where a counting allocator is set (the Mac's
/// example); 0 otherwise.
#[cfg(not(target_os = "horizon"))]
use crate::allocations;
#[cfg(target_os = "horizon")]
fn allocations() -> usize {
    0
}

/// Times `f` run `n` times: ns each.
fn each(name: &str, n: u32, mut f: impl FnMut(u32)) {
    let t = Instant::now();
    for i in 0..n {
        f(i);
    }
    println!("bench: {name:24} {:9.1} ns", t.elapsed().as_secs_f64() * 1e9 / f64::from(n));
}

/// The plain operations.
pub fn ops() {
    let mut acc = 1.0f32;
    each("f32 mul-add", 4_000_000, |i| acc = black_box(acc * 0.999_9 + (i & 7) as f32));
    let mut acc = 1.0f32;
    each("f32 div", 1_000_000, |i| acc = black_box(acc / (1.0 + (i & 7) as f32) + 1.0));
    let mut acc = 0.0f32;
    each("f32 sqrt", 1_000_000, |i| acc = black_box(acc + (i as f32).sqrt()));
    let mut acc = 0.0f32;
    each("f32 sin", 200_000, |i| acc = black_box(acc + (i as f32 * 0.001).sin()));
    let mut acc = 0.0f64;
    each("f64 log2 (libm)", 200_000, |i| acc = black_box(acc + (f64::from(i) + 1.0).log2()));
    let mut acc = 0.0f32;
    each("batch depth", 200_000, |i| acc = black_box(acc + soft::batch::depth(i as f32 * 1000.0)));
    let mut acc = 0.0f64;
    each("f64 mul-add", 1_000_000, |i| acc = black_box(acc * 0.999_9 + f64::from(i & 7)));
    let mut acc = 0u64;
    each("u64 div", 1_000_000, |i| acc = black_box(acc.wrapping_add(0xdead_beef_cafe / (u64::from(i) | 1))));
    let m = glam::Mat4::from_cols_array(&[0.5; 16]);
    let mut v = glam::Vec4::ONE;
    each("mat4 * vec4", 1_000_000, |_| v = black_box(m * v * 0.5));
    each("Vec 48 B alloc+free", 200_000, |i| drop(black_box(Vec::<u8>::with_capacity(48 + (i & 15) as usize))));
    each("Vec 64 KB alloc+free", 20_000, |_| drop(black_box(Vec::<u8>::with_capacity(65536))));
    each("Vec push 1000 u32", 2_000, |i| {
        let mut v = Vec::new();
        for k in 0..1000 {
            v.push(k ^ i);
        }
        black_box(v);
    });
    let mut map = HashMap::new();
    each("HashMap<u32,u32> insert", 200_000, |i| {
        map.insert(i.wrapping_mul(2_654_435_761), i);
    });
    let mut hit = 0u32;
    each("HashMap<u32,u32> get", 200_000, |i| hit = black_box(hit + map.get(&i.wrapping_mul(2_654_435_761)).copied().unwrap_or(0)));
    let src = vec![1u8; 65536];
    let mut dst = vec![0u8; 65536];
    each("memcpy 64 KB", 2_000, |_| dst.copy_from_slice(black_box(&src)));
    black_box(dst);
    each("Instant::now", 100_000, |_| { black_box(Instant::now()); });
}

/// The opening cutscene, `frames` frames stepped and batched, nothing drawn.
/// With `gpu_models`, batched as the GPU path batches (rigid and bone
/// models left to the vertex shader, not timed here).
pub fn opening(disc: PathBuf, archive: Arc<Archive>, frames: u32, gpu_models: bool) {
    let t = Instant::now();
    let mut session = match Session::new_game_opening(disc, archive.clone(), None) {
        Ok(s) => s,
        Err(e) => return println!("bench: opening: {e}"),
    };
    println!("bench: opening set up in {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    let mut assets = Assets::new(archive);
    let mut pad = Pad::default();
    let (mut step, mut batch, mut tris) = (Duration::ZERO, Duration::ZERO, 0usize);
    let (mut convert, mut to_gl) = (Duration::ZERO, Duration::ZERO);
    // Every batch's vertices and draws, to tell a change that keeps the
    // output from one that does not.
    let mut digest = std::hash::DefaultHasher::new();
    // The same, word by word (no `usize` lengths, so the Vita's equal the
    // Mac's): CPU vertices, draws, and the GPU meshes' inputs.
    let mut parts: [std::hash::DefaultHasher; 4] = Default::default();
    let mut seen = std::collections::HashSet::new();
    let mut morphs_checked = 0;
    let every = 50;
    for n in 1..=frames {
        pad.read(&Raw { analog: true, lx: 128, ly: 128, rx: 128, ry: 128, ..Raw::default() });
        let a0 = allocations();
        let t0 = Instant::now();
        let frame = session.step(&pad);
        let t1 = Instant::now();
        let a1 = allocations();
        let _ = session.take_events();
        assets.set_overlay(session.archive());
        #[cfg(not(target_os = "horizon"))]
        if n == frames {
            crate::sizes(true);
        }
        soft::batch::CONVERT_LOG.store(n == frames, std::sync::atomic::Ordering::Relaxed);
        let b = soft::batch::batch_with(&frame, &mut assets, gpu_models);
        soft::batch::CONVERT_LOG.store(false, std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(target_os = "horizon"))]
        if n == frames {
            crate::sizes(false);
        }
        if n == frames {
            let (mut models, mut mmats, mut prims) = (0, 0, 0);
            for c in &frame.cmds {
                match c {
                    piney_draw::Cmd::Model(m) => {
                        models += 1;
                        mmats += m.mmats.len();
                    }
                    piney_draw::Cmd::Prim(_) => prims += 1,
                    piney_draw::Cmd::Shadow(_) => {}
                }
            }
            println!(
                "bench: last frame: allocations step {} batch {}; {models} models, {mmats} mmats, {prims} prims, {} draws, {} verts",
                a1 - a0,
                allocations() - a1,
                b.draws.len(),
                b.verts.len()
            );
        }
        batch += t1.elapsed();
        step += t1 - t0;
        tris += b.verts.len() / 3;
        convert += b.convert_time;
        to_gl += b.to_gl_time;
        {
            use std::hash::Hash;
            for v in &b.verts {
                (v.pos.map(f32::to_bits), v.uv.map(f32::to_bits), v.rgba).hash(&mut digest);
            }
            // As `{:?}` printed the draws before they had a mesh index.
            let draws: Vec<String> = b
                .draws
                .iter()
                .map(|d| format!("GlDraw {{ state: {:?}, first: {:?}, count: {:?} }}", d.state, d.first, d.count))
                .collect();
            format!("[{}]", draws.join(", ")).hash(&mut digest);
            use std::hash::Hasher;
            let words = |h: &mut std::hash::DefaultHasher, w: &[f32]| w.iter().for_each(|x| h.write_u32(x.to_bits()));
            for v in &b.verts {
                words(&mut parts[0], &v.pos);
                words(&mut parts[0], &v.uv);
                parts[0].write_u32(u32::from_le_bytes(v.rgba));
            }
            for d in draws {
                parts[1].write(d.as_bytes());
            }
            for m in &b.meshes {
                let h = &mut parts[2];
                words(h, &m.matrix);
                words(h, &m.turn);
                m.nodes.iter().for_each(|n| words(h, n));
                m.bones.iter().for_each(|n| words(h, n));
                m.morph_lanes.iter().for_each(|l| words(h, l));
                words(h, &m.uv_row);
                words(h, &m.uv_scale);
                if m.is_morph() {
                    let (vs, idx) = m.morph_vertices();
                    morphs_checked += 1;
                    // The GPU's split buffers hold the same numbers.
                    let (base, base_idx) = m.morph_base();
                    assert_eq!(base_idx, idx);
                    let diffs: Vec<Vec<[f32; 3]>> = (0..m.morph_keys.len()).map(|k| m.morph_diff(k)).collect();
                    for (i, v) in vs.iter().enumerate() {
                        let b = &base[i];
                        assert!(b.base == v.base && b.normal == v.normal && b.uv == v.uv && b.colour == v.colour);
                        assert_eq!(diffs[0][i], v.diff, "morph diff");
                        if let Some(d) = diffs.get(1) {
                            assert_eq!(d[i], v.diff2, "morph diff2");
                        }
                    }
                }
                // Each vertex buffer the first time it is drawn.
                if seen.insert(m.key) {
                    let h = &mut parts[3];
                    let idx = if m.is_skin() {
                        let (vs, idx) = m.skin_vertices();
                        for v in &vs {
                            for a in [&v.p0, &v.n0, &v.p1, &v.n1] {
                                words(h, a);
                            }
                            words(h, &v.uv);
                            h.write_u32(u32::from_le_bytes(v.colour));
                        }
                        idx
                    } else if m.is_morph() {
                        let (vs, idx) = m.morph_vertices();
                        for v in &vs {
                            for a in [&v.base, &v.normal, &v.diff, &v.diff2] {
                                words(h, a);
                            }
                            words(h, &v.uv);
                        }
                        idx
                    } else {
                        let (vs, idx) = m.vertices();
                        for v in &vs {
                            words(h, &v.pos);
                            words(h, &v.normal);
                            words(h, &v.uv);
                            h.write_u32(u32::from_le_bytes(v.colour));
                        }
                        idx
                    };
                    idx.iter().for_each(|&i| h.write_u16(i));
                }
            }
        }
        if n % every == 0 {
            println!(
                "bench: {n:5} step {:.2} ms batch {:.2} ms (convert {:.2}, to GL {:.2}) {} tris | {}",
                step.as_secs_f64() * 1000.0 / f64::from(every),
                batch.as_secs_f64() * 1000.0 / f64::from(every),
                convert.as_secs_f64() * 1000.0 / f64::from(every),
                to_gl.as_secs_f64() * 1000.0 / f64::from(every),
                tris / every as usize,
                session.title()
            );
            (step, batch, tris) = (Duration::ZERO, Duration::ZERO, 0);
            (convert, to_gl) = (Duration::ZERO, Duration::ZERO);
        }
    }
    println!("bench: {morphs_checked} morph meshes' split buffers checked");
    println!("bench: batch digest {:016x}", std::hash::Hasher::finish(&digest));
    let [v, d, m, b] = parts.map(|h| std::hash::Hasher::finish(&h));
    println!("bench: portable digests: verts {v:016x} draws {d:016x} meshes {m:016x} buffers {b:016x}");
}
