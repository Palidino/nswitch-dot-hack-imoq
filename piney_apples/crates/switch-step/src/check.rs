//! The GPU's model shaders checked against the CPU on the console itself:
//! a frame drawn with each kind of mmat on the GPU alone (and each skin
//! shader variant), read back and compared with all of it on the CPU.

use piney_desktop::soft::{self, Assets};

use crate::gl_draw::{Renderer, Viewport};

/// Pixels differing by more than 24 in a channel, and their bounds.
fn compare(want: &[u8], got: &[u8], view: Viewport) -> (usize, (i32, i32), (i32, i32)) {
    let (mut off, mut lo, mut hi) = (0usize, (i32::MAX, i32::MAX), (-1, -1));
    for (i, (a, b)) in want.chunks_exact(4).zip(got.chunks_exact(4)).enumerate() {
        if a.iter().zip(b).take(3).any(|(&x, &y)| x.abs_diff(y) > 24) {
            off += 1;
            let (x, y) = (i as i32 % view.w, view.h - 1 - i as i32 / view.w);
            lo = (lo.0.min(x), lo.1.min(y));
            hi = (hi.0.max(x), hi.1.max(y));
        }
    }
    (off, lo, hi)
}

/// The check, its lines on stdout (`switch-step: gpu check ...`).
pub fn gpu_check(frame: &piney_draw::Frame, assets: &mut Assets, gpu: &mut Renderer, view: Viewport) {
    use soft::batch::{GPU_BONE, GPU_KINDS, GPU_MORPH, GPU_RIGID, GPU_SKIN};
    use std::sync::atomic::Ordering::Relaxed;
    let cpu = soft::batch::batch_with(frame, assets, false);
    gpu.draw(&cpu, view);
    let want = gpu.read(view);
    drop(cpu);
    let mut runs: Vec<(String, u8, usize)> = [("rigid", GPU_RIGID), ("bone", GPU_BONE), ("morph", GPU_MORPH), ("all", 0x0f)]
        .into_iter()
        .map(|(n, k)| (n.to_string(), k, 0))
        .collect();
    for (v, name) in gpu.skin_variants().into_iter().enumerate() {
        runs.push((format!("skin [{v}] {name}"), GPU_SKIN, v));
    }
    for (name, kinds, variant) in runs {
        GPU_KINDS.store(kinds, Relaxed);
        gpu.set_skin_variant(variant);
        let b = soft::batch::batch_with(frame, assets, true);
        let meshes = b.meshes.len();
        gpu.draw(&b, view);
        drop(b);
        let (off, lo, hi) = compare(&want, &gpu.read(view), view);
        println!("switch-step: gpu check {name}: {meshes} meshes, {off} pixels off, in ({}, {})-({}, {})", lo.0, lo.1, hi.0, hi.1);
    }
    GPU_KINDS.store(0x0f, Relaxed);
    gpu.set_skin_variant(0);
}
