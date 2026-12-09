//! A disc image's port data (its event scripts as `EVENTS.EVS`, the tables),
//! made by piney-build in `$PINEY_HOME/data/<stem>-<size>/` as the desktop
//! launcher makes it. The Vita reads it from `ux0:data/dothack/piney`.
//!
//! PINEY_HOME=DIR cargo run --release -p vita-step --example port_data -- DISC.iso

fn main() {
    let disc = std::env::args().nth(1).expect("usage: port_data DISC.iso");
    match piney_build::image_data(std::path::Path::new(&disc)) {
        Ok(true) => println!("port data made for {disc}"),
        Ok(false) => println!("{disc} needs no port data (or has it)"),
        Err(e) => {
            eprintln!("port data: {e}");
            std::process::exit(1);
        }
    }
}
