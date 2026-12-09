//! The Switch's C libraries for the link: libnx, devkitA64's newlib and
//! libgcc, and devkitPro's Mesa (EGL, the GL dispatch, nouveau's DRM).
//! `DEVKITPRO` names the toolchain (port/switch/build.sh sets it).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=DEVKITPRO");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("horizon") {
        return;
    }
    let dkp = std::env::var("DEVKITPRO").unwrap_or_else(|_| "/opt/devkitpro".into());
    let gcc = std::fs::read_dir(format!("{dkp}/devkitA64/lib/gcc/aarch64-none-elf"))
        .ok()
        .and_then(|d| d.flatten().map(|e| e.path()).max())
        .expect("devkitA64's GCC library folder (DEVKITPRO)");
    for dir in ["libnx/lib", "portlibs/switch/lib", "devkitA64/aarch64-none-elf/lib/pic"] {
        println!("cargo:rustc-link-search=native={dkp}/{dir}");
    }
    println!("cargo:rustc-link-search=native={}/pic", gcc.display());
    glue(&dkp);
    // Mesa first: it needs libnx, newlib and libstdc++ after it.
    for lib in ["EGL", "glapi", "drm_nouveau", "nx", "stdc++", "sysbase", "c", "m", "gcc"] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
}

/// `glue/switch_glue.c` compiled by clang (`CLANG`, LLVM's) against
/// libnx's and newlib's headers (clang's own for the compiler's, not
/// GCC's), and linked in as an object.
fn glue(dkp: &str) {
    println!("cargo:rerun-if-changed=glue/switch_glue.c");
    println!("cargo:rerun-if-env-changed=CLANG");
    let clang = std::env::var("CLANG").unwrap_or_else(|_| "/opt/homebrew/opt/llvm/bin/clang".into());
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("switch_glue.o");
    let status = std::process::Command::new(&clang)
        .args(["--target=aarch64-none-elf", "-march=armv8-a+crc+crypto", "-mtune=cortex-a57"])
        .args(["-O2", "-fPIE", "-ffunction-sections", "-fdata-sections", "-D__SWITCH__"])
        .arg(format!("-isystem{dkp}/libnx/include"))
        .arg(format!("-isystem{dkp}/devkitA64/aarch64-none-elf/include"))
        .args(["-c", "glue/switch_glue.c", "-o"])
        .arg(&out)
        .status()
        .unwrap_or_else(|e| panic!("{clang}: {e} (set CLANG to LLVM's clang)"));
    assert!(status.success(), "switch_glue.c did not compile");
    println!("cargo:rustc-link-arg={}", out.display());
}
