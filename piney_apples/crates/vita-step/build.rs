//! The Vita's message dialog shim (src/dialog.c), on the Vita only.
fn main() {
    println!("cargo:rerun-if-changed=src/dialog.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("vita") {
        let sdk = std::env::var("VITASDK").unwrap_or_else(|_| format!("{}/vitasdk", std::env::var("HOME").unwrap_or_default()));
        cc::Build::new().file("src/dialog.c").include(format!("{sdk}/arm-vita-eabi/include")).flag("-O2").compile("vita_step_dialog");
    }
}
