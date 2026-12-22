//! `save_locations DISC [INFECTION]`: make a later volume's port data in
//! full from its disc (and Infection's, by default `infection.iso` beside
//! it) and write where everything was found to
//! `crates/piney-gen/saved/<module>.txt`, which the generator then uses for
//! those discs instead of searching (see piney-gen's `saved`).

use std::path::PathBuf;

use piney_data::iso::Iso;

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let disc = PathBuf::from(args.next().ok_or("usage: save_locations DISC [INFECTION]")?);
    let infection = args.next().map_or_else(|| disc.with_file_name("infection.iso"), PathBuf::from);
    let mut iso = Iso::open(&disc).map_err(|e| format!("{}: {e}", disc.display()))?;
    let v = iso.volume().map_err(|e| e.to_string())?;
    piney_build::use_disc(piney_data::volume::Volume::Inf, &infection);
    // The other games' discs beside it: Outbreak's and Quarantine's
    // searches use Mutation's too.
    for f in std::fs::read_dir(disc.parent().unwrap_or(std::path::Path::new("."))).into_iter().flatten().flatten() {
        let f = f.path();
        if f.extension().is_some_and(|x| x.eq_ignore_ascii_case("iso"))
            && let Ok(w) = Iso::open(&f).and_then(|mut i| i.volume())
            && w != piney_data::volume::Volume::Inf
        {
            piney_build::use_disc(w, &f);
        }
    }
    piney_build::use_disc(v, &disc);
    piney_build::infection_beside(v)?;
    piney_gen::saved::start_recording();
    let t = std::time::Instant::now();
    piney_build::port_files(&mut iso)?;
    let gv = piney_gen::volume::VOLUMES[v as usize];
    let text = piney_gen::saved::record(gv)?;
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../piney-gen/saved/{}.txt", gv.module()));
    std::fs::write(&out, &text).map_err(|e| format!("{}: {e}", out.display()))?;
    eprintln!("{v}: made in {:.1} s; {} lines -> {}", t.elapsed().as_secs_f64(), text.lines().count(), out.display());
    Ok(())
}
