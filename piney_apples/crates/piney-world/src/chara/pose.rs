//! A `ccAnm` playing one Anime chunk of a scene file: its time, one
//! `_AnimateForward` a frame (`docs/engine/animation.md`), the notes a step
//! passes, and what it poses - object matrices through the Obj parents
//! under the anm's own root, texture offsets, morph weights.

use std::collections::HashMap;

use glam::Mat4;
use piney_data::anim::Ticks;
use piney_data::vu0::{self, M4, mul_matrix};
use piney_desktop::assets::SceneFile;

/// One object of a `ccAnm` ([`Play::instances`]).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Instance {
    /// The object the index names (an ExtObj copy is its own).
    pub entry: u32,
    /// The Obj it is an instance of: whose model and shadow it draws.
    pub object: u32,
    pub world: Mat4,
    /// Its own transparency (`localtp`).
    pub alpha: f32,
}

/// One animation's playback.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Play {
    /// Index into [`SceneFile::anims`].
    pub anim: usize,
    /// `frameNow * 256 + frameCnt`.
    pub time: Ticks,
    /// The time the controllers were last evaluated at.
    pub posed: Ticks,
    pub frame_spd: u32,
    /// Entries ([`Instance::entry`]) their owner hid after the step
    /// (transparency 0 on the `ccObj`, until the next step's
    /// `SetAnmCtrlWork`): not drawn.
    pub hidden: Vec<u32>,
}

impl Play {
    /// `ccAnm::SetAnm` of the named animation: frame 0.
    pub fn new(file: &SceneFile, name: &str) -> Option<Self> {
        Some(Play { anim: file.anim(name)?, time: 0, posed: 0, frame_spd: 256, hidden: Vec::new() })
    }

    /// `_AnimateForward(frameSpd)`: true when a play-once animation ends.
    pub fn forward(&mut self, file: &SceneFile) -> bool {
        let f = file.anims[self.anim].forward(self.time, self.frame_spd);
        if let Some(t) = f.pose_at {
            self.posed = t;
        }
        self.time = f.time;
        f.ended
    }

    /// [`Play::forward`], and the (event, param) of each note the step passed, in
    /// the order `ccAnm::NoteProcess` (main 0x00152210) hands them on
    /// ([`piney_data::anim::Animation::passed_notes`]). Empty when the frame did
    /// not change. The game keeps these on the anm (`noteRoot`) until its next
    /// `_AnimateForward`, so a caller that hands notes on after a clip change
    /// without a step in between should keep the last ones.
    pub fn forward_notes(&mut self, file: &SceneFile) -> (bool, Vec<(u32, u32)>) {
        let (f, notes) = file.anims[self.anim].forward_notes(self.time, self.frame_spd);
        if let Some(t) = f.pose_at {
            self.posed = t;
        }
        self.time = f.time;
        (f.ended, notes)
    }

    /// The frame whose records were last applied (morph weights).
    pub fn frame(&self) -> u32 {
        self.posed >> 8
    }

    /// World matrices of the anm's objects ([`Play::instances`]; a piece
    /// several entries name is the last one's, as `SetAnm` gives the
    /// clump's node to it) and of every other object in `extra` (a clump's
    /// nodes), each of those at rest (the identity) under its Obj parent,
    /// and `root` over those whose parent is outside the set.
    pub fn worlds(&self, file: &SceneFile, root: Mat4, extra: &[u32]) -> HashMap<u32, Mat4> {
        let tracks = self.tracks(file);
        let instances = self.instances_from(file, root, mul_matrix, &tracks);
        self.worlds_from(file, root, extra, &instances, mul_matrix, &tracks)
    }

    /// Every track's local now ([`piney_data::anim::Animation::track_locals_at`]),
    /// for [`Play::instances_from`] and [`Play::worlds_from`] to share.
    pub fn tracks(&self, file: &SceneFile) -> Vec<piney_data::anim::Local> {
        file.anims[self.anim].track_locals_at(self.posed)
    }

    /// [`Play::tracks`] for poses that are only drawn: exact while
    /// `piney_desktop::EXACT_DRAW_MATRICES` holds, else in the host's floats
    /// ([`piney_data::anim::Animation::track_locals_native`]).
    pub fn drawn_tracks(&self, file: &SceneFile) -> Vec<piney_data::anim::Local> {
        if piney_desktop::EXACT_DRAW_MATRICES.load(std::sync::atomic::Ordering::Relaxed) {
            self.tracks(file)
        } else {
            let native = file.anims[self.anim].track_locals_native(self.posed);
            // PINEY_CHECK_TRACKS=1: against the exact locals, relative to
            // each matrix's size.
            static CHECK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *CHECK.get_or_init(|| std::env::var_os("PINEY_CHECK_TRACKS").is_some()) {
                for (n, e) in native.iter().zip(self.tracks(file)) {
                    let f = |m: &piney_data::vu0::M4| {
                        m.as_flattened().iter().map(|&x| f32::from_bits(x)).collect::<Vec<_>>()
                    };
                    let (a, b) = (f(&n.matrix), f(&e.matrix));
                    // The rotation-scale columns, then the translation.
                    for r in [0..12, 12..16] {
                        let size = b[r.clone()].iter().fold(1.0f32, |s, x| s.max(x.abs()));
                        let off = a[r.clone()].iter().zip(&b[r]).fold(0.0f32, |s, (x, y)| s.max((x - y).abs()));
                        assert!(off <= size * 2e-5 && n.alpha == e.alpha, "native track {a:?} against exact {b:?}");
                    }
                }
            }
            native
        }
    }

    /// [`Play::worlds`] with the anm's objects' [`Play::instances`] (under
    /// the same `root`) and the [`Play::tracks`] already made, for a caller
    /// that draws them too, and its products by `mul`
    /// (`piney_desktop::draw_mul` for drawn ones).
    pub fn worlds_from(
        &self,
        file: &SceneFile,
        root: Mat4,
        extra: &[u32],
        instances: &[Instance],
        mul: fn(&M4, &M4) -> M4,
        tracks: &[piney_data::anim::Local],
    ) -> HashMap<u32, Mat4> {
        let _prof = piney_data::prof::scope(piney_data::prof::PLAY_WORLDS);
        let locals = file.anims[self.anim].local_bits_from(tracks, self.posed);
        let sc = &file.scene;
        let mut set: Vec<u32> = locals.keys().copied().collect();
        set.extend(extra.iter().copied());
        let mut out: HashMap<u32, M4> = instances.iter().map(|i| (i.object, vu0::of_mat4(i.world))).collect();
        let root = vu0::of_mat4(root);
        #[allow(clippy::too_many_arguments)]
        fn w(
            mul: fn(&M4, &M4) -> M4,
            sc: &piney_data::scene::Scene,
            locals: &HashMap<u32, M4>,
            set: &[u32],
            root: &M4,
            cache: &mut HashMap<u32, M4>,
            obj: u32,
            depth: u32,
        ) -> M4 {
            if let Some(m) = cache.get(&obj) {
                return *m;
            }
            let local = locals.get(&obj).unwrap_or(&vu0::UNIT);
            let parent = sc.ext_parent.get(&obj).or_else(|| sc.parent.get(&obj)).copied().unwrap_or(0);
            let m = if parent != 0 && parent != obj && depth < 64 && set.contains(&parent) {
                mul(&w(mul, sc, locals, set, root, cache, parent, depth + 1), local)
            } else {
                mul(root, local)
            };
            cache.insert(obj, m);
            m
        }
        for &o in &set {
            w(mul, sc, &locals, &set, &root, &mut out, o, 0);
        }
        out.into_iter().map(|(o, m)| (o, vu0::to_mat4(&m))).collect()
    }

    /// `node`'s matrix of [`Play::worlds`], the same products in the same
    /// order but only along its parents: for a caller that wants one node
    /// (a hand) every frame, not the whole body.
    pub fn world_of(&self, file: &SceneFile, root: Mat4, extra: &[u32], node: u32) -> Option<Mat4> {
        let _prof = piney_data::prof::scope(piney_data::prof::PLAY_WORLD_OF);
        let m = self.walk_to(file, root, extra, node);
        // PINEY_CHECK_WORLD_OF=1: against the whole body's, to the bit.
        static CHECK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *CHECK.get_or_init(|| std::env::var_os("PINEY_CHECK_WORLD_OF").is_some()) {
            let all = self.worlds(file, root, extra).get(&node).copied();
            let bits = |m: Option<Mat4>| m.map(|m| m.to_cols_array().map(f32::to_bits));
            assert_eq!(bits(all), bits(m), "world_of {node:#x}");
        }
        m
    }

    /// [`Play::world_of`]'s walk.
    fn walk_to(&self, file: &SceneFile, root: Mat4, extra: &[u32], node: u32) -> Option<Mat4> {
        let a = &file.anims[self.anim];
        let sc = &file.scene;
        let root = vu0::of_mat4(root);
        // An anm object's is its last entry's instance (`worlds` collects
        // the instances by object, the later over the earlier).
        let last = |o: u32| a.objects.iter().rposition(|&(_, obj)| obj == o);
        // Only the tracks along the chain are worked out.
        let mut poses: HashMap<usize, Option<piney_data::anim::Local>> = HashMap::new();
        let parents = a.entry_parents(sc);
        let mut instance = |k: usize| -> M4 {
            // `instances`' parent and product, up the chain.
            let mut chain = vec![k];
            loop {
                let c = *chain.last().unwrap_or(&k);
                match parents[c] {
                    Some(q) if chain.len() <= 64 => chain.push(q),
                    _ => break,
                }
            }
            let mut local = |c: usize| {
                poses.entry(c).or_insert_with(|| a.entry_local_at(c, self.posed)).map_or(vu0::UNIT, |p| p.matrix)
            };
            let mut it = chain.iter().rev();
            let mut m = mul_matrix(&root, &local(*it.next().unwrap_or(&k)));
            for &c in it {
                m = mul_matrix(&m, &local(c));
            }
            m
        };
        if let Some(k) = last(node) {
            return Some(vu0::to_mat4(&instance(k)));
        }
        let mut locals: HashMap<u32, Option<M4>> = HashMap::new();
        let mut target = |o: u32| *locals.entry(o).or_insert_with(|| a.target_local_at(o, self.posed));
        let mut in_set = |o: u32| target(o).is_some() || extra.contains(&o);
        if !in_set(node) {
            return None;
        }
        // `worlds`' walk for an object no entry names.
        let mut chain = vec![node];
        let top = loop {
            let o = *chain.last().unwrap_or(&node);
            if let Some(k) = last(o).filter(|_| o != node) {
                chain.pop();
                break Some(instance(k));
            }
            let p = sc.ext_parent.get(&o).or_else(|| sc.parent.get(&o)).copied().unwrap_or(0);
            if p != 0 && p != o && chain.len() <= 64 && in_set(p) {
                chain.push(p);
            } else {
                break None;
            }
        };
        // Every object of the chain was looked up by `in_set`.
        let local = |o: u32| locals.get(&o).copied().flatten().unwrap_or(vu0::UNIT);
        let mut it = chain.iter().rev();
        let mut m = match top {
            Some(t) => t,
            None => root,
        };
        if top.is_none() {
            m = mul_matrix(&m, &local(*it.next().unwrap_or(&node)));
        }
        for &o in it {
            m = mul_matrix(&m, &local(o));
        }
        Some(vu0::to_mat4(&m))
    }

    /// The objects `ccAnm::SetAnm` (main 0x00150f50) makes and `ccAnm::Draw`
    /// (0x001524d0) draws, in the index's order: one `ccObj` per entry of
    /// [`piney_data::anim::Animation::objects`] (the clump's node for the last
    /// entry naming it, a new one for each other). Each hangs from the entry
    /// its chunk names, or from `root` when the index has none (0x00151a24),
    /// its world matrix `_SetLWMatrix`'s product (main 0x00138380) of the
    /// parent's and its local one. A clump node no entry names is not drawn.
    pub fn instances(&self, file: &SceneFile, root: Mat4) -> Vec<Instance> {
        self.instances_from(file, root, mul_matrix, &self.tracks(file))
    }

    /// [`Play::instances`] of the [`Play::tracks`] already made, with its
    /// products by `mul` (`piney_desktop::draw_mul` for drawn ones).
    pub fn instances_from(
        &self,
        file: &SceneFile,
        root: Mat4,
        mul: fn(&M4, &M4) -> M4,
        tracks: &[piney_data::anim::Local],
    ) -> Vec<Instance> {
        let a = &file.anims[self.anim];
        let sc = &file.scene;
        let p0 = piney_data::prof::scope(piney_data::prof::INST_LOCALS);
        let poses = a.entry_locals_from(tracks, self.posed);
        drop(p0);
        let p1 = piney_data::prof::scope(piney_data::prof::INST_PARENTS);
        let parents = a.entry_parents(sc);
        drop(p1);
        let locals: Vec<M4> = poses.iter().map(|p| p.map_or(vu0::UNIT, |p| p.matrix)).collect();
        let root = vu0::of_mat4(root);
        fn world(
            mul: fn(&M4, &M4) -> M4,
            k: usize,
            parents: &[Option<usize>],
            locals: &[M4],
            root: &M4,
            out: &mut [Option<M4>],
            depth: u32,
        ) -> M4 {
            if let Some(m) = out[k] {
                return m;
            }
            let m = match parents[k] {
                Some(p) if depth < 64 => mul(&world(mul, p, parents, locals, root, out, depth + 1), &locals[k]),
                _ => mul(root, &locals[k]),
            };
            out[k] = Some(m);
            m
        }
        let mut worlds = vec![None; a.objects.len()];
        a.objects
            .iter()
            .zip(&poses)
            .enumerate()
            .map(|(k, (&(entry, object), pose))| Instance {
                entry,
                object,
                world: vu0::to_mat4(&world(mul, k, parents, &locals, &root, &mut worlds, 0)),
                alpha: pose.as_ref().map_or(1.0, |p| p.alpha),
            })
            .collect()
    }

    /// The animated `ccMaterial::u/v` as STROW values, by material.
    pub fn uv_rows(&self, file: &SceneFile) -> HashMap<u32, [u8; 2]> {
        file.anims[self.anim]
            .materials
            .iter()
            .map(|m| {
                let (cu, cv) = file.scene.materials.get(&m.material).map_or((0, 0), |mt| (mt.crop_u, mt.crop_v));
                let [u, v] = m.offsets(self.posed, cu, cv);
                (m.material, [(u >> 4) as u8, (v >> 4) as u8])
            })
            .collect()
    }

    /// The morph targets and weights of each morpher at the current frame.
    pub fn morph(&self, file: &SceneFile) -> Vec<(u32, Vec<(u32, f32)>)> {
        file.anims[self.anim].morph_weights_at(self.frame()).into_iter().map(|(m, t)| (m, t.to_vec())).collect()
    }
}
